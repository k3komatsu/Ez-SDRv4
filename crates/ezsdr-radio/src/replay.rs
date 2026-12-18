//! The Replay radio's pure rules (RM-40): the DRAM plan, tiling, upload time, the earliest start, the Stop window and the sub-period parts.
//! No state and no clock: the Mock and, in 8c-2b, the UHD Module call these functions, so that a rule is written once.

use crate::x3xx::{self, ReplayTxTerms};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::stream::{LateOutcome, LatePolicy};
use ezsdr_kernel::time::{Duration, Rational};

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
