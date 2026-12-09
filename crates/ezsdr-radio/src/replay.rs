//! The Replay radio's pure rules (RM-40): the DRAM plan, tiling, upload time, the earliest start, the Stop window and the sub-period parts.
//! No state and no clock: the Mock and, in 8c-2b, the UHD Module call these functions, so that a rule is written once.

use crate::x3xx::{self, ReplayTerms};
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
pub fn upload_ns(terms: &ReplayTerms, bytes: u64) -> i64 {
    let ns = (u128::from(bytes) * 1_000_000_000).div_ceil(u128::from(terms.tx_upload_bytes_per_s.max(1)));
    i64::try_from(ns).unwrap_or(i64::MAX).saturating_add(terms.tx_upload_fixed_ns)
}

/// RM-40: the lead of a Replay start, the larger of the device lead and the issue lead.
pub fn lead_ns(device_lead_ns: i64, terms: &ReplayTerms) -> i64 {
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

/// RM-40: the booking `order` is cancelled at `now`: it frees its own share and no more. It counts as ended at the earlier of its end and `now`, so each upload
/// behind it (a greater `order`) starts no earlier than that, and the time already spent on the wire is not given back. `false` when `order` is not in `uploads`.
pub fn cancel_upload(uploads: &mut Vec<Upload>, order: u64, now: i64) -> bool {
    let Some(end) = link_schedule(uploads).into_iter().find(|(o, _)| *o == order).map(|(_, end)| end) else { return false };
    uploads.iter_mut().filter(|upload| upload.order > order).for_each(|upload| upload.ready = upload.ready.max(end.min(now)));
    uploads.retain(|upload| upload.order != order);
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

/// What a Replay Stop at `now` bounds (RM-16, RM-40): `end = s + W` unrounded, the exclusive payload `cut`, the first transmit sample at or after `end`, and `busy_until`,
/// the root tick of that sample, until which a transmit value is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StopReach {
    /// `s + W`, unrounded: the next booking's Stop term.
    pub end: i64,
    /// The first sample not radiated.
    pub cut: i64,
    /// The root tick of `cut`.
    pub busy_until: i64,
}

/// RM-16, RM-40: the reach of a Replay Stop at `now` with the stream's window `window`, in checked arithmetic and without the host's close margin; `None` when `now`, `s + W`, its
/// sample or that sample's instant does not fit the clock (the Stop is refused). `at_or_after` and `instant` are the stream's clock, as for [`start_floor`].
pub fn stop_reach(now: i64, window: i64, at_or_after: impl Fn(i64) -> Option<i64>, instant: impl Fn(i64) -> Option<i64>) -> Option<StopReach> {
    at_or_after(now)?;
    let end = now.checked_add(window)?;
    let cut = at_or_after(end)?;
    Some(StopReach { end, cut, busy_until: instant(cut)? })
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
