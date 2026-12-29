//! The Replay radio's pure rules (RM-40): the DRAM plan, tiling, upload time, the earliest start, the Stop window, the sub-period parts and the receive Replay's
//! window, readout time and schedule, readiness, record span, word bounds, intervals and tails.
//! No state and no clock: the Mock and the UHD Module call these functions, so that a rule is written once.

use crate::payloads::RxOverflowCause;
use crate::x3xx::{self, ReplayRxTerms, ReplayTxTerms};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::stream::{LateOutcome, LatePolicy};
use ezsdr_kernel::time::{Duration, Rational};
use std::collections::{BTreeMap, BTreeSet};

/// A span: `start` and `len` in bytes of the DRAM in a [`Dram`], in samples of a period in a [`sub_period_parts`] result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Span {
    /// First byte or sample.
    pub start: u64,
    /// Length, in the unit of the use.
    pub len: u64,
}

/// The DRAM plan of one Replay block: one equal share per channel from the bottom, transmit ports first, and the zero region at the top.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Dram {
    /// The DRAM word in bytes.
    pub word_bytes: u64,
    /// The zero region at the top.
    pub zero: Span,
    /// One share in bytes.
    pub share_bytes: u64,
    /// The shares, transmit ports first.
    pub shares: Vec<Span>,
}

impl Dram {
    /// `radio.tx.repeat_max_samples`: a share in 4-byte samples.
    pub fn repeat_max_samples(&self) -> u64 {
        self.share_bytes / 4
    }
    /// `radio.tx.repeat_align_samples`: a word in 4-byte samples.
    pub fn repeat_align_samples(&self) -> u64 {
        self.word_bytes / 4
    }
}

/// Why no plan exists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DramRefusal {
    /// No transmit and no receive channel.
    NoChannels,
    /// More channels than the block has ports.
    PortsExceeded {
        /// Channels asked.
        needed: u64,
        /// Ports the block has.
        ports: u64,
    },
    /// The zero region is half the memory or more, or a share would be empty.
    MemoryTooSmall,
}

/// RM-40: the DRAM plan for `tx` transmit and `rx` receive channels on a block of `ports` ports. Ports are judged before bytes; the zero region is
/// [`x3xx::REPLAY_ZERO_SAMPLES`] samples at the top and each of the `tx + rx` shares is `((mem - zero) / channels / word) * word`.
pub fn plan_dram(mem_bytes: u64, word_bytes: u64, tx: u64, rx: u64, ports: u64) -> Result<Dram, DramRefusal> {
    let channels = tx.saturating_add(rx);
    if channels == 0 {
        return Err(DramRefusal::NoChannels);
    }
    if channels > ports {
        return Err(DramRefusal::PortsExceeded { needed: channels, ports });
    }
    let zero_bytes = x3xx::REPLAY_ZERO_SAMPLES * 4;
    if zero_bytes * 2 >= mem_bytes {
        return Err(DramRefusal::MemoryTooSmall);
    }
    let share_bytes = (mem_bytes - zero_bytes) / channels / word_bytes * word_bytes;
    if share_bytes == 0 {
        return Err(DramRefusal::MemoryTooSmall);
    }
    let shares = (0..channels).map(|i| Span { start: i * share_bytes, len: share_bytes }).collect();
    Ok(Dram { word_bytes, zero: Span { start: mem_bytes - zero_bytes, len: zero_bytes }, share_bytes, shares })
}

/// RM-40: the length in samples a repeat of `len` samples is uploaded at: the least multiple of `len` that reaches `K` words (8192 samples), at most the
/// largest multiple of `len` within the share. `None` for `len` 0, odd, or over the share.
pub fn tile_samples(len: u64, share_samples: u64) -> Option<u64> {
    if len == 0 || len % 2 != 0 || len > share_samples {
        return None;
    }
    let target = x3xx::REPLAY_K_WORDS * (x3xx::REPLAY_WORD_BYTES / 4);
    Some((target.div_ceil(len) * len).min(share_samples / len * len))
}

/// RM-40: the bytes one booking uploads: its tiling, 4 bytes a sample, on every one of the stream's `channels` ports. `None` as [`tile_samples`], or when the bytes overflow.
pub fn upload_bytes(len: u64, share_samples: u64, channels: u64) -> Option<u64> {
    tile_samples(len, share_samples).and_then(|t| t.checked_mul(4)?.checked_mul(channels))
}

/// RM-40: the upload time of `bytes`, `C + ceil(bytes * 10^9 / U)` in nanoseconds, saturating.
pub fn upload_ns(terms: &ReplayTxTerms, bytes: u64) -> i64 {
    let ns = (u128::from(bytes) * 1_000_000_000).div_ceil(u128::from(terms.tx_upload_bytes_per_s.max(1)));
    i64::try_from(ns).unwrap_or(i64::MAX).saturating_add(terms.tx_upload_fixed_ns)
}

/// RM-40: the lead of a Replay start, the larger of the device lead and the issue lead.
pub fn lead_ns(device_lead_ns: i64, terms: &ReplayTxTerms) -> i64 {
    device_lead_ns.max(terms.tx_issue_lead_ns)
}

/// The earliest start of a Replay booking (RM-40).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StartFloor {
    /// The earliest start in root ticks, unrounded: the late decision's shortfall (`late_by`) is measured against it.
    pub floor: i64,
    /// The one transmit-lattice sample at or after `floor`: the placement and the on-time check.
    pub k: i64,
}

/// RM-40: the earliest start, `floor = max(instant(at_or_after(decided)), stop_bound, link_free_at) + upload_ticks + lead_ticks`, and
/// `k = at_or_after(floor)`; `None` when the receipt snap, the sum, the final snap or that sample's instant does not fit the clock (an upload that cannot end before the clock does). `upload_ticks` and `lead_ticks` are root ticks, each rounded up from its nanoseconds by the caller. `decided` is snapped to the sample at or after it, as the ordinary path does (`ordinary_k`); the Stop bound and the earlier uploads
/// enter unrounded and the sum is rounded once, at the end. A Stop bound at or before `decided` adds nothing. `at_or_after` and `instant` are the stream's clock,
/// which each Provider passes in as fallible snaps (`None` outside the clock), as for [`stop_reach`], and applied as given: a snap clamped at sample 0 raises a `decided` before the clock's origin to the origin,
/// one that is not clamped keeps it and can return a negative `k`; every caller takes `k` for the placement and the late decision.
pub fn start_floor(
    decided: i64,
    stop_bound: Option<i64>,
    link_free_at: Option<i64>,
    lead_ticks: i64,
    upload_ticks: i64,
    at_or_after: impl Fn(i64) -> Option<i64>,
    instant: impl Fn(i64) -> Option<i64>,
) -> Option<StartFloor> {
    let base = instant(at_or_after(decided)?)?.max(stop_bound.unwrap_or(i64::MIN)).max(link_free_at.unwrap_or(i64::MIN));
    let floor = base.checked_add(upload_ticks)?.checked_add(lead_ticks)?;
    let k = at_or_after(floor)?;
    instant(k)?;
    Some(StartFloor { floor, k })
}

/// One booking's upload on a device link (RM-40): it starts at the later of `ready` (the booking's decision and Stop terms) and the end of the upload before it in
/// `order`, and takes `dur` root ticks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Upload {
    /// The booking's order of receipt.
    pub order: u64,
    /// The earliest root tick the upload starts at.
    pub ready: i64,
    /// Its duration in root ticks.
    pub dur: i64,
    /// The preparation term inside `ready` (RM-40): a cancel inside it holds the link to `ready`.
    pub prepare: i64,
}

/// RM-40: the schedule of a device link: the uploads sorted by `order`, each with its end in root ticks, saturating.
pub fn link_schedule(uploads: &[Upload]) -> Vec<(u64, i64)> {
    let mut sorted = uploads.to_vec();
    sorted.sort_by_key(|upload| upload.order);
    // shortcut: saturating, because the Mock's accepted bookings satisfy `end + lead <= i64::MAX` (RM-40); a pure caller passes only uploads `start_floor` returned `Some` for.
    let mut end = i64::MIN;
    sorted
        .iter()
        .map(|upload| {
            (upload.order, {
                end = end.max(upload.ready).saturating_add(upload.dur);
                end
            })
        })
        .collect()
}

/// RM-40: the instant the link is free of `uploads`, the end of the last; `None` for none.
pub fn link_free_at(uploads: &[Upload]) -> Option<i64> {
    link_schedule(uploads).last().map(|&(_, end)| end)
}

/// RM-40: the largest chunk a Replay upload hands to the link in one call (256 KiB, UR-28b).
pub const UPLOAD_CHUNK_BYTES: u64 = 256 * 1024;

/// RM-40: the link time of one upload chunk, `ceil(UPLOAD_CHUNK_BYTES * 10^9 / U)` in nanoseconds, without the fixed term `C` (a booking pays `C` once, before its first byte, so a chunk already
/// on the wire has paid it): what a cancelled upload still holds the link for.
pub fn chunk_hold_ns(terms: &ReplayTxTerms) -> i64 {
    upload_ns(terms, UPLOAD_CHUNK_BYTES).saturating_sub(terms.tx_upload_fixed_ns)
}

/// RM-40: the booking `order` is cancelled at `now`: it frees its own share and no more. Whether or not its declared start has passed (a Provider's owner may start an upload before it), it may have a chunk on
/// the wire, so the link is held until that chunk has landed, at the earlier of the upload's end and `now + hold` (`hold` = [`chunk_hold_ns`] in root ticks), and no earlier than the earlier of its `ready` and
/// `now` plus its preparation term (RM-40). The booking stays in `uploads` as a tombstone, of no duration, ready at that instant: every upload behind it, and a booking made later when none is behind it, starts
/// no earlier than that, and the time already spent on the wire is not given back. `false` when `order` is not in `uploads`.
pub fn cancel_upload(uploads: &mut [Upload], order: u64, now: i64, hold: i64) -> bool {
    let Some(end) = link_schedule(uploads).into_iter().find(|(o, _)| *o == order).map(|(_, end)| end) else {
        return false;
    };
    let freed = end.min(now.saturating_add(hold));
    // A preparation that may have begun by `now` holds the owner's place on the link until it ends: the earlier of `ready` and `now` plus the term (RM-40).
    let prepared = uploads.iter().find(|upload| upload.order == order).map_or(now, |upload| upload.ready.min(now.saturating_add(upload.prepare)));
    let freed = freed.max(prepared);
    uploads.iter_mut().filter(|upload| upload.order == order).for_each(|upload| (upload.ready, upload.dur) = (freed, 0));
    true
}

/// RM-40: drops the leading uploads that ended at or before `now`, which no later booking can wait for, and keeps their ends in the `ready` of the next, so the
/// schedule of the rest is unchanged.
pub fn prune_uploads(uploads: &mut Vec<Upload>, now: i64) {
    uploads.sort_by_key(|upload| upload.order);
    let mut end = i64::MIN;
    let mut done = 0;
    for upload in uploads.iter() {
        let next = end.max(upload.ready).saturating_add(upload.dur);
        if next > now {
            break;
        }
        end = next;
        done += 1;
    }
    uploads.drain(..done);
    if let Some(first) = uploads.first_mut() {
        first.ready = first.ready.max(end);
    }
}

/// RM-40: the late decision of a Replay booking at sample `target` (`target_ticks` its root tick, rounded down) against `floor`: on time at or after `floor.k`, otherwise
/// late by `floor.floor - target_ticks` root ticks, which `late_by` turns into a `Duration` (rounded towards more lateness, never 0) and the policy maps to its outcome.
pub fn late_outcome<E>(policy: LatePolicy, target: i64, floor: StartFloor, target_ticks: i64, late_by: impl FnOnce(i64) -> Result<Duration, E>) -> Result<LateOutcome, E> {
    if target >= floor.k {
        return Ok(LateOutcome::OnTime {});
    }
    let late_by = late_by(floor.floor.saturating_sub(target_ticks))?;
    Ok(match policy {
        LatePolicy::RejectAtPlan => LateOutcome::PlanViolation { late_by },
        LatePolicy::SendAsapAndFlag => LateOutcome::SendAsap { late_by },
        LatePolicy::DropAndFlag => LateOutcome::Drop { late_by },
    })
}

/// RM-40: the Stop window `W = T + N / rate` in root ticks: `t_ticks` plus `n_samples` at `ticks_per_sample`, rounded up.
pub fn stop_window_ticks(t_ticks: i64, n_samples: u64, ticks_per_sample: Rational) -> i64 {
    x3xx::rx_span_ticks(n_samples, ticks_per_sample, t_ticks)
}

/// What a Replay Stop at `now` bounds (RM-16, RM-40): `end = max(s, at) + W` unrounded (`s + W` when no issued repeat starts later), the exclusive payload `cut`, the first transmit sample at or after `end`, and `busy_until`,
/// the root tick of that sample, until which a transmit value is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StopReach {
    /// `max(s, at) + W`, unrounded: the next booking's Stop term.
    pub end: i64,
    /// The first sample not radiated.
    pub cut: i64,
    /// The root tick of `cut`.
    pub busy_until: i64,
}

/// R4's text for a repeated waveform over RM-13's limit (UR-39, MR-43); `rule` is the Provider's rule id (`UR-21`, `MR-16`).
pub fn refusal_over_limit(rule: &str, len: u64, max: u64) -> String {
    format!("{rule}: a repeated waveform of {len} samples is over RM-13's limit of {max} samples")
}

/// R4's text for a repeated waveform that is not a multiple of RM-13's alignment.
pub fn refusal_not_aligned(rule: &str, len: u64, align: u64) -> String {
    format!("{rule}: a repeated waveform of {len} samples is not a multiple of RM-13's alignment of {align} samples")
}

/// RM-16, RM-40: the reach of a Replay Stop at `now` with the stream's window `window`, in checked arithmetic and without the host's close margin. `at` is the start of the issued repeat
/// the Stop finds (the latest, in root ticks), `None` when none was issued: a repeat issued and not yet started is bounded from its start, `max(s, at) + W`, because the device may still
/// start it after the Stop. `None` when `now`, `max(s, at) + W`, its
/// sample or that sample's instant does not fit the clock (the Stop is refused). `at_or_after` and `instant` are the stream's clock, as for [`start_floor`].
pub fn stop_reach(now: i64, at: Option<i64>, window: i64, at_or_after: impl Fn(i64) -> Option<i64>, instant: impl Fn(i64) -> Option<i64>) -> Option<StopReach> {
    at_or_after(now)?;
    let end = now.max(at.unwrap_or(now)).checked_add(window)?;
    let cut = at_or_after(end)?;
    Some(StopReach { end, cut, busy_until: instant(cut)? })
}

/// Why [`booking_floor`] has no floor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FloorRefusal<E> {
    /// The waveform has no upload ([`upload_bytes`]: odd, empty or over the share).
    NoUpload,
    /// The caller's nanosecond-to-tick conversion failed.
    Ticks(E),
    /// The earliest start, or the one the upload's own start needs, does not fit the clock ([`start_floor`]).
    DoesNotFit,
}

/// A Replay booking's earliest start and its upload (RM-40): the floor of [`start_floor`], the upload's own `ready` instant, its duration and its preparation term in root ticks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BookingFloor {
    /// The earliest start: the Stop term, the device link's earlier uploads, this upload and the lead.
    pub floor: StartFloor,
    /// The upload's `ready`: the snapped receipt and Stop bound plus the preparation term, without the link's term, the upload and the lead (an [`Upload`]'s `ready`).
    pub ready: i64,
    /// The upload's duration (an [`Upload`]'s `dur`).
    pub upload_ticks: i64,
    /// The preparation term inside `ready` (an [`Upload`]'s `prepare`).
    pub prepare_ticks: i64,
}

/// RM-40: the one composition of a Replay booking's earliest start, which the Mock and the UHD Module's admission both call: the tiled bytes of `len` samples on `channels` ports
/// ([`upload_bytes`]), their upload, the lead and the preparation ([`upload_ns`], [`lead_ns`], `terms.tx_prepare_ns`) each converted to root ticks by `ticks` (rounded up). `ready` is
/// [`start_floor`] with the Stop term `stop_bound` and the preparation as its upload; the floor is [`start_floor`] with `ready` as its Stop term and the link's free instant
/// `link_free_at`. `decided` is the receipt (owner, 2026-12-09), never raised to the clock's origin less the lead.
#[allow(clippy::too_many_arguments)]
pub fn booking_floor<E>(
    terms: &ReplayTxTerms,
    device_lead_ns: i64,
    len: u64,
    repeat_max_samples: u64,
    channels: u64,
    decided: i64,
    stop_bound: Option<i64>,
    link_free_at: Option<i64>,
    ticks: impl Fn(i64) -> Result<i64, E>,
    at_or_after: impl Fn(i64) -> Option<i64>,
    instant: impl Fn(i64) -> Option<i64>,
) -> Result<BookingFloor, FloorRefusal<E>> {
    let bytes = upload_bytes(len, repeat_max_samples, channels).ok_or(FloorRefusal::NoUpload)?;
    let upload = ticks(upload_ns(terms, bytes)).map_err(FloorRefusal::Ticks)?;
    let lead = ticks(lead_ns(device_lead_ns, terms)).map_err(FloorRefusal::Ticks)?;
    let prepare = ticks(terms.tx_prepare_ns).map_err(FloorRefusal::Ticks)?;
    // The preparation runs before the upload and holds no link ahead of it: it delays the upload's own start only (RM-40).
    let ready = start_floor(decided, stop_bound, None, 0, prepare, &at_or_after, &instant).ok_or(FloorRefusal::DoesNotFit)?.floor;
    // `ready` is at or after the snapped receipt, so as the Stop term it makes the base `max(ready, link_free_at)`.
    let floor = start_floor(decided, Some(ready), link_free_at, lead, upload, at_or_after, instant).ok_or(FloorRefusal::DoesNotFit)?;
    Ok(BookingFloor { floor, ready, upload_ticks: upload, prepare_ticks: prepare })
}

/// A Replay Stop that radiated: the unrounded bound `max(s, at) + W` (the next booking's Stop term), the exclusive payload cut at the sample at or after it, and the busy end
/// `instant(cut)` that refuses a transmit value, on the SampleClock `domain`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayStop {
    /// The transmit SampleClock the Stop was made on.
    pub domain: ClockDomainId,
    /// `max(s, at) + W`, unrounded.
    pub bound: i64,
    /// The first sample not radiated.
    pub cut: i64,
    /// The root tick of `cut`.
    pub busy_until: i64,
}

/// What a Replay Stop decides for the stream's record: the busy `bound` the record refuses a value until, the `region` `(first sample, cut)` it halts, and the new `stop` term when the Stop radiated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StopDecision {
    /// The root tick a transmit value is refused until: this Stop's `busy_until` when it radiated, an earlier radiating Stop's while that holds, else `now`.
    pub bound: i64,
    /// `(the sample at the Stop, the payload cut)`; `None` when the Stop's instant has no sample.
    pub region: Option<(i64, i64)>,
    /// The stream's term after a Stop that radiated; `None` when it did not (the earlier term stays).
    pub stop: Option<ReplayStop>,
}

/// RM-16, RM-40: the one selection of a Replay Stop at `now` on the clock `domain`, with `reach` from [`stop_reach`] and `at_stop` the sample at or after `now`. A Stop that radiates bounds the
/// stream until its `busy_until` and cuts at `cut`; one that cancelled only unissued bookings while an earlier radiating Stop still holds (`handover`, same `domain`, `busy_until > now`) keeps
/// that Stop's bound and cut (RM-21); otherwise it leaves no region and no busy end.
pub fn stop_term(earlier: Option<ReplayStop>, domain: ClockDomainId, radiates: bool, handover: bool, now: i64, reach: StopReach, at_stop: Option<i64>) -> StopDecision {
    if radiates {
        StopDecision { bound: reach.busy_until, region: at_stop.map(|at| (at, reach.cut)), stop: Some(ReplayStop { domain, bound: reach.end, cut: reach.cut, busy_until: reach.busy_until }) }
    } else if let Some(earlier) = earlier.filter(|earlier| handover && earlier.domain == domain && earlier.busy_until > now) {
        StopDecision { bound: earlier.busy_until, region: at_stop.map(|at| (at, earlier.cut)), stop: None }
    } else {
        StopDecision { bound: now, region: at_stop.map(|at| (at, at)), stop: None }
    }
}

/// RM-40: whole periods of `len` samples in one lease command at `samples_per_s`: the periods in one second, rounded to the nearest (a tie up), at least one. A period over a second is one
/// command of one period; [`sub_period_parts`] cuts it. The UHD Module's lease length; the Mock models no lease.
pub fn periods_per_command(len: u64, samples_per_s: Rational) -> u64 {
    let (num, period) = (u128::from(samples_per_s.num()), u128::from(samples_per_s.den()) * u128::from(len.max(1)));
    // Nearest with a tie up, as `(2 num + period) / (2 period)`, written so that no product leaves u128 (`period` is below 2^128).
    let (whole, rest) = (num / period, num % period);
    u64::try_from(whole + u128::from(rest >= period - rest)).unwrap_or(u64::MAX).max(1)
}

/// RM-40: whether a held repeat starting at root tick `start` is not yet issued at `now`: it is handed to the device `issue_lead` before its start, so a Stop strictly before that
/// instant cancels it.
pub fn unissued(start: i64, issue_lead: i64, now: i64) -> bool {
    start.saturating_sub(issue_lead) > now
}

/// RM-40: a period of `len` samples at `samples_per_s` is `k = ceil(period / 1 s)` parts of whole words, the first `words mod k` one word longer. `None` for `len` 0,
/// odd, or fewer words than parts (`samples_per_s` is a `Rational`, so a rate of 0 cannot be asked).
pub fn sub_period_parts(len: u64, samples_per_s: Rational) -> Option<Vec<Span>> {
    if len == 0 || len % 2 != 0 {
        return None;
    }
    let k = (u128::from(len) * u128::from(samples_per_s.den())).div_ceil(u128::from(samples_per_s.num()));
    let words = u128::from(len / 2);
    if words < k {
        return None;
    }
    let (base, extra) = (words / k, words % k);
    let mut start = 0;
    (0..k)
        .map(|i| {
            let len = 2 * u64::try_from(base + u128::from(i < extra)).ok()?;
            start += len;
            Some(Span { start: start - len, len })
        })
        .collect()
}

// ------------------------------------------------------------ receive Replay (RM-40)

/// RM-40: the receive window `w_r` in root ticks: one Replay packet of `spp` samples at `ratio` plus `allowance_ticks`, at most `cap_ticks`. It is
/// `x3xx::rx_wait_ticks` with the packet for both the block length and the packet: a receive Replay radio never uses the host's `block_len`.
pub fn rx_window_ticks(spp: u64, ratio: Rational, allowance_ticks: i64, cap_ticks: i64) -> i64 {
    x3xx::rx_wait_ticks(spp, spp, ratio, allowance_ticks, cap_ticks)
}

/// RM-40: the readout time of `bytes` from the device memory: `C_r + ceil(bytes * 10^9 / U_r)` nanoseconds, saturating.
pub fn readout_ns(terms: &ReplayRxTerms, bytes: u64) -> i64 {
    let ns = (u128::from(bytes) * 1_000_000_000).div_ceil(u128::from(terms.rx_readout_bytes_per_s.max(1)));
    i64::try_from(ns).unwrap_or(i64::MAX).saturating_add(terms.rx_readout_fixed_ns)
}

/// RM-40: the earliest instant of a readout chunk, in nanoseconds after the readout's start: `ceil(bytes_before * 10^9 / U_r)`, without the fixed cost
/// `C_r`. A Provider issues chunk `k` no earlier than the readout's start plus this with the bytes before chunk `k`.
pub fn chunk_issue_ns(terms: &ReplayRxTerms, bytes_before: u64) -> i64 {
    let ns = (u128::from(bytes_before) * 1_000_000_000).div_ceil(u128::from(terms.rx_readout_bytes_per_s.max(1)));
    i64::try_from(ns).unwrap_or(i64::MAX)
}

/// A receive Replay readout booked on the radio's device link (RM-40).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Readout {
    /// The booking order of receipt: the arrival order of the `start_rx` that began the segment.
    pub order: u64,
    /// The earliest root tick the readout starts at: the segment's cut plus the settle time.
    pub ready: i64,
    /// Its duration in root ticks.
    pub dur: i64,
}

/// RM-40: the readouts of a radio's device link sorted by booking `order`, serialized one at a time. Each starts at the later of `free_at` (the end of the
/// last finished readout; `None` is `-∞`) or the previous readout's end and its `ready`, and ends `dur` root ticks later, saturating.
pub fn readout_schedule(free_at: Option<i64>, readouts: &[Readout]) -> Vec<(u64, i64, i64)> {
    let mut sorted = readouts.to_vec();
    sorted.sort_by_key(|readout| readout.order);
    let mut end = free_at.unwrap_or(i64::MIN);
    sorted
        .into_iter()
        .map(|readout| {
            let start = end.max(readout.ready);
            end = start.saturating_add(readout.dur);
            (readout.order, start, end)
        })
        .collect()
}

/// RM-40: the ready instant of the next segment of a stream: `max(receipt, last_end + w_r)`, where `last_end` is the end of the last readout of the
/// stream's queue or of its finished readout (`None` when neither exists) and `w` is `w_r` in root ticks.
pub fn rx_ready(receipt: i64, last_end: Option<i64>, w: i64) -> i64 {
    last_end.map_or(receipt, |end| receipt.max(end.saturating_add(w)))
}

/// One entry of a radio's readout queue as [`ReadoutLedger::queue`] places it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Queued {
    /// The booking order of its segment.
    pub order: u64,
    /// Its stream.
    pub stream: usize,
    /// The root tick its readout starts at.
    pub start: i64,
    /// The root tick its readout ends at.
    pub end: i64,
}

/// RM-40: what a radio's readout queue keeps beyond the segments its Provider still plans: the settled segments, the readouts begun and finished, the floor a `Stop` leaves and each stream's last end.
/// Declared times only: nothing measured enters. `planned` is, each time, the segments the Provider's plan holds with a cut above sample 0, as `(stream, booking)`; a finished or settled order may
/// still be among them (a plan keeps a segment until it is pruned) and every order is counted once.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ReadoutLedger {
    /// The end of the last finished readout.
    free_at: Option<i64>,
    /// The latest `Stop`'s receipt: no readout that had not started by then starts before it. A booking that vanishes frees the queue behind it, and the floor keeps what is behind from starting in the past.
    floor: Option<i64>,
    /// The start of every readout begun (or due by a `Stop`'s receipt): later bookings move what is queued behind them, never what has begun.
    started: BTreeMap<u64, i64>,
    /// The segments that are quiet, at their real duration, with their streams.
    settled: BTreeMap<u64, (usize, Readout)>,
    finished: BTreeSet<u64>,
    last_end: BTreeMap<usize, i64>,
}

impl ReadoutLedger {
    /// Forgets the finished orders whose segments `planned` no longer holds: orders are not reused, so none of them can come back, and a long Session keeps no more than its plan does.
    pub fn prune(&mut self, planned: &[(usize, Readout)]) {
        self.finished.retain(|order| planned.iter().any(|(_, booking)| booking.order == *order));
    }

    /// The finished orders still kept.
    pub fn finished_kept(&self) -> usize {
        self.finished.len()
    }

    /// The segment of `stream` is quiet: `readout`, with its real duration, takes the place of the planned booking of its order.
    pub fn settle(&mut self, stream: usize, readout: Readout) {
        self.settled.insert(readout.order, (stream, readout));
    }

    /// The queue as it stands: the unfinished segments served one at a time in booking order after the last finished readout, a started one at its start.
    pub fn queue(&self, planned: &[(usize, Readout)]) -> Vec<Queued> {
        let mut booked: BTreeMap<u64, (usize, Readout)> = self.settled.clone();
        for &(stream, booking) in planned.iter().filter(|(_, booking)| !self.finished.contains(&booking.order)) {
            booked.entry(booking.order).or_insert((stream, booking));
        }
        let floor = self.floor.unwrap_or(i64::MIN);
        let inputs: Vec<Readout> = booked.values().map(|&(_, b)| Readout { ready: self.started.get(&b.order).copied().unwrap_or_else(|| b.ready.max(floor)), ..b }).collect();
        // `booked` iterates by order and the schedule serves by order, so they line up one for one.
        readout_schedule(self.free_at, &inputs).into_iter().zip(booked.values()).map(|((order, start, end), &(stream, _))| Queued { order, stream, start, end }).collect()
    }

    /// The ready instant ([`rx_ready`]) of a segment of `stream` booked at `receipt`: after the stream's last booking on the queue, or its last finished readout.
    pub fn ready(&self, planned: &[(usize, Readout)], stream: usize, receipt: i64, w: i64) -> i64 {
        let queued = self.queue(planned).into_iter().filter(|queued| queued.stream == stream).max_by_key(|queued| queued.order).map(|queued| queued.end);
        rx_ready(receipt, queued.or(self.last_end.get(&stream).copied()), w)
    }

    /// The readout of `order` has begun at `start`.
    pub fn begin(&mut self, order: u64, start: i64) {
        self.started.insert(order, start);
    }

    /// The begun readout of the settled `order` is over, at its declared end however early or late it really was.
    pub fn finish(&mut self, order: u64) {
        let start = self.started.remove(&order).expect("a finished readout had begun");
        let (stream, readout) = self.settled.remove(&order).expect("a finished readout was settled");
        let end = start.saturating_add(readout.dur);
        self.finished.insert(order);
        self.last_end.insert(stream, end);
        self.free_at = Some(self.free_at.map_or(end, |free| free.max(end)));
    }

    /// The segment of `order` will never be read (refused, vanished before it began, or given up): it leaves the queue, and nothing it declared counts, and a start `release` marked for it goes. Never called for a readout under way.
    pub fn forget(&mut self, order: u64) {
        self.started.remove(&order);
        self.settled.remove(&order);
        self.finished.insert(order);
    }

    /// A `Stop` received at `now` may remove a booking that held the queue (a cut at sample 0): call this before. Every readout the queue starts by `now` has started and keeps its start, and none of the
    /// others starts before `now`. A `Stop` that removes nothing changes nothing: what starts by `now` is kept, and a floor of `now` leaves every other entry where it is.
    // shortcut: a single step that spans an overrun, the readouts behind the record it shortens and a `Stop` keeps those readouts behind the longer record; the Kernel steps at every wakeup (KC-20), so no Run does. Upgrade if a driver steps coarsely.
    pub fn release(&mut self, planned: &[(usize, Readout)], now: i64) {
        for queued in self.queue(planned).into_iter().filter(|queued| queued.start <= now) {
            self.started.entry(queued.order).or_insert(queued.start);
        }
        self.floor = Some(self.floor.map_or(now, |floor| floor.max(now)));
    }
}

/// RM-40: the byte span a segment records in its port's DRAM `share`: from `share.start + 4 * s_p` for `4 * (samples - s_p)` bytes, or `None` when the
/// range is outside the share or `s_p` or `samples` is not aligned to a DRAM word of `align_samples` samples (RM-40's guard (3)).
pub fn record_span(share: Span, s_p: u64, samples: u64, align_samples: u64) -> Option<Span> {
    let align = align_samples.max(1);
    if s_p % align != 0 || samples % align != 0 || samples < s_p {
        return None;
    }
    let start = share.start.checked_add(s_p.checked_mul(4)?)?;
    let len = samples.checked_sub(s_p)?.checked_mul(4)?;
    let end = start.checked_add(len)?;
    let share_end = share.start.checked_add(share.len)?;
    (end <= share_end).then_some(Span { start, len })
}

/// RM-40: the guaranteed end of one port's record: `samples` when `!overrun` and `align * words == samples - s_p` (the segment filled the range), `s_p`
/// for no word, and otherwise `s_p + align * (words - 1)`, never above `samples` (`s_p <= samples`). An `overrun` never takes the full branch: the device's last
/// word may be partial. `align` is the DRAM word in samples (2 on X300; 4 or 16 on X4xx).
pub fn guaranteed_end(s_p: u64, words: u64, samples: u64, overrun: bool, align_samples: u64) -> u64 {
    if words == 0 {
        return s_p.min(samples);
    }
    let align = align_samples.max(1);
    let full = samples >= s_p && u128::from(words) * u128::from(align) == u128::from(samples - s_p);
    (if !overrun && full { samples } else { s_p.saturating_add(align.saturating_mul(words - 1)) }).min(samples)
}

/// RM-40: the words recorded by the overrun at sample `k_f`: `ceil((k_f - s_p) / align)` samples per word, and 0 when `k_f <= s_p`.
pub fn overrun_words(s_p: u64, k_f: u64, align_samples: u64) -> u64 {
    if k_f <= s_p {
        return 0;
    }
    (k_f - s_p).div_ceil(align_samples.max(1))
}

/// RM-40: the fewest words (at most the range's words) whose [`guaranteed_end`] is at or after `c`: the fullness at which a provider may stop the radio
/// (RM-16, RM-40). `align` is the DRAM word in samples.
pub fn stop_words(s_p: u64, c: u64, samples: u64, align_samples: u64) -> u64 {
    let align = align_samples.max(1);
    if c <= s_p || samples <= s_p {
        return 0;
    }
    let full = (samples - s_p) / align;
    let partial = (c - s_p).div_ceil(align).saturating_add(1);
    partial.min(full)
}

/// RM-40: the intervals of one segment's cut `c`: `A = max s_p` is the end of the missing head, `B = min(c, min g_p)` the end of the guaranteed common
/// region, and `P` the first sample not published, clamped to `[A, max(A, B)]`. The four intervals `[0, A)`, `[A, P)`, `[P, max(A, B))` and
/// `[max(A, B), c)` are disjoint, have non-negative lengths and sum to `c`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RxIntervals {
    /// `A`: the first sample every port recorded from.
    pub a: i64,
    /// `B = min(c, min g_p)`: the end every port guarantees.
    pub b: i64,
    /// `P`: the first sample not published (the end of the last published block), within `[A, max(A, B)]`.
    pub p: i64,
}

impl RxIntervals {
    /// The head's length, `A` (`[0, A)`).
    pub fn head(&self) -> i64 {
        self.a.max(0)
    }
    /// The published interval's length, `P - A` (`[A, P)`).
    pub fn published(&self) -> i64 {
        (self.p - self.a).max(0)
    }
    /// The unread interval's length, `max(A, B) - P` (`[P, max(A, B))`).
    pub fn unread(&self) -> i64 {
        (self.a.max(self.b) - self.p).max(0)
    }
    /// The unrecorded interval's length, `c - max(A, B)` (`[max(A, B), c)`).
    pub fn unrecorded(&self, c: i64) -> i64 {
        (c - self.a.max(self.b)).max(0)
    }
}

/// RM-40: the intervals from the per-port starts `s_p` (each at most `c`, i.e. `s_p <= c`) and guaranteed ends `g_p` of a segment cut at `c`, and its first
/// sample not published (the end of the last published block), `published`. `A = max s_p`, `B = min(c, min g_p)`, and `P` is clamped to `[A, max(A, B)]`.
pub fn intervals(starts: &[i64], ends: &[i64], c: i64, published: i64) -> RxIntervals {
    let a = starts.iter().copied().max().unwrap_or(0);
    let b = ends.iter().copied().min().map_or(c, |g| g.min(c));
    let p = published.max(a).min(a.max(b));
    RxIntervals { a, b, p }
}

/// How a receive Replay segment ended (RM-40).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SegmentEnd {
    /// The readout finished.
    Delivered,
    /// The Run ended in order.
    RunEnd,
    /// An abort or a device loss.
    Abort,
}

/// The tails of a receive Replay segment (RM-40).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RxTails {
    /// `RX_UNREAD`: the first unread sample and the samples lost.
    pub unread: Option<(i64, u64)>,
    /// `RX_OVERFLOW`: the first lost sample, the samples lost and the cause.
    pub overflow: Option<(i64, u64, RxOverflowCause)>,
}

/// RM-40: the tails of a segment ending as `end`: with nothing common (`B <= A`) one `overrun` of `[0, c)` unless it is aborted; else `Delivered` has the unrecorded tail as `overrun` when non-empty, `RunEnd` has the unread interval and
/// the unrecorded tail, and `Abort` has neither. With `retries_exhausted` (a Provider that retries its readout) `Delivered` leaves one tail `[P, c)`
/// whose cause is `overrun` when `B < c` and `sequence` otherwise (RM-17).
pub fn rx_tails(intervals: RxIntervals, c: i64, end: SegmentEnd, retries_exhausted: bool) -> RxTails {
    if end == SegmentEnd::Abort {
        return RxTails { unread: None, overflow: None };
    }
    // Nothing common to the ports: no block carries the head `[0, A)`, so the whole segment up to its cut is lost.
    if intervals.b <= intervals.a {
        return RxTails { unread: None, overflow: (c > 0).then_some((0, c as u64, RxOverflowCause::Overrun)) };
    }
    let common = intervals.a.max(intervals.b);
    let unread_len = (common - intervals.p).max(0) as u64;
    let unread = (end == SegmentEnd::RunEnd && unread_len > 0).then_some((intervals.p, unread_len));
    let overflow = if end == SegmentEnd::Delivered && retries_exhausted {
        let lost = (c - intervals.p).max(0) as u64;
        (lost > 0).then_some((intervals.p, lost, if intervals.b < c { RxOverflowCause::Overrun } else { RxOverflowCause::Sequence }))
    } else {
        let lost = (c - common).max(0) as u64;
        (lost > 0).then_some((common, lost, RxOverflowCause::Overrun))
    };
    RxTails { unread, overflow }
}
