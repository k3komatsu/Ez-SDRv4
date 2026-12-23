//! The UHD Module's Replay radio (RM-40, design 18). 8c-2b-1: the admission state `Control` keeps for a Replay stream: the declared link schedule, the bookings not yet ended and the
//! Stop term. The floor, the Stop reach and the link rules are the shared ones in `ezsdr_radio::replay`; this file is the only place the Provider composes them (`rp2b_x01`).
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod arm;
pub(crate) mod block;
pub(crate) mod call;
pub(crate) mod closing;
pub(crate) mod obs;
pub(crate) mod rx;
pub(crate) mod tx;

use super::core::{Clock, Core};
use ezsdr_radio::replay::{self, BookingFloor, ReplayStop, StopReach, Upload};
use ezsdr_radio::x3xx::ReplayTxTerms;

/// One Replay booking `Control` admitted and no Stop has ended yet (RM-40): which stream and device hold it and its first sample. The issue edge is derived from `start` (`replay::unissued`).
struct Admitted {
    order: u64,
    stream: usize,
    device: usize,
    start: i64,
}

/// What `Control` knows of the Replay bookings it admitted: the device links' declared schedules (RM-40: the declared durations only; the observed end of an upload is never written back) and the
/// bookings a Stop may still cancel. One writer, under the `streams` lock.
#[derive(Default)]
pub(crate) struct Admission {
    next_order: u64,
    uploads: BTreeMap<usize, Vec<Upload>>,
    admitted: Vec<Admitted>,
    /// Bookings an owner has claimed for issue: what a Stop counts as issued (the record of the claim, not a reading of the clock).
    claimed: BTreeSet<u64>,
    /// The device links' upload order (RM-40), one queue a device (R3.1): dispatch state, never the declared schedule.
    link: BTreeMap<usize, block::LinkQueue>,
}

impl Admission {
    /// The instant device `device`'s link is free of the uploads booked before (RM-40).
    pub fn link_free_at(&self, device: usize) -> Option<i64> {
        self.uploads.get(&device).and_then(|uploads| replay::link_free_at(uploads))
    }

    /// Booking `order` joins device `device`'s link queue.
    pub fn register(&mut self, device: usize, order: u64) {
        self.link.entry(device).or_default().register(order);
    }

    /// Whether `order` is the head of device `device`'s link queue at root tick `now`: the one booking that may send a chunk.
    pub fn is_head(&self, device: usize, order: u64, now: i64) -> bool {
        self.link.get(&device).is_some_and(|queue| queue.is_head(order, now))
    }

    /// Whether `order` is in device `device`'s link queue, head or not (a test reads it).
    #[cfg(test)]
    pub fn in_link(&self, device: usize, order: u64) -> bool {
        self.link.get(&device).is_some_and(|queue| queue.contains(order))
    }

    /// Booking `order` leaves device `device`'s link queue (uploaded, cancelled or refused); a head that leaves with a tombstone holds the link until its instant (RM-40).
    pub fn done(&mut self, device: usize, order: u64) {
        let freed = self.freed_at(device, order);
        if let Some(queue) = self.link.get_mut(&device) {
            queue.done(order, freed);
        }
    }

    /// The root tick a cancelled booking `order` frees device `device`'s link at (RM-40, `replay::cancel_upload`: its tombstone's `ready`), `None` when it left no tombstone.
    pub fn freed_at(&self, device: usize, order: u64) -> Option<i64> {
        self.uploads.get(&device)?.iter().find(|upload| upload.order == order && upload.dur == 0).map(|upload| upload.ready)
    }

    /// The order of receipt the next booking takes (RM-40): taken before the booking is built, so that the booking carries it and a refusal leaves a gap, never a reused number.
    pub fn reserve(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order = order.saturating_add(1);
        order
    }

    /// A booking accepted at `now` with the `order` [`Admission::reserve`] gave: the uploads that ended by `now` are dropped (the schedule of the rest is unchanged), then its upload joins the device's
    /// schedule at its declared duration.
    pub fn admit(&mut self, order: u64, device: usize, stream: usize, start: i64, floor: &BookingFloor, now: i64) {
        let uploads = self.uploads.entry(device).or_default();
        replay::prune_uploads(uploads, now);
        uploads.push(Upload { order, ready: floor.ready, dur: floor.upload_ticks, prepare: floor.prepare_ticks });
        self.admitted.push(Admitted { order, stream, device, start });
    }

    /// The owner moved booking `order` to a later first sample at its issue (send-asap): the ledger's start follows, so that a later Stop judges it by where it plays. The declared schedule is unchanged
    /// (RM-40: the upload ended before the issue).
    pub fn moved(&mut self, order: u64, start: i64) {
        if let Some(admitted) = self.admitted.iter_mut().find(|admitted| admitted.order == order) {
            admitted.start = start;
        }
    }

    /// The owner dropped or refused booking `order` after its admission (a late drop, a refused upload or first play): it leaves the ledger and frees its share of the link as a cancel does (RM-40: the time
    /// already spent on the wire is not given back).
    pub fn dropped(&mut self, order: u64, now: i64, hold: i64) {
        let Some(at) = self.admitted.iter().position(|admitted| admitted.order == order) else { return };
        let admitted = self.admitted.remove(at);
        self.claimed.remove(&admitted.order);
        if let Some(uploads) = self.uploads.get_mut(&admitted.device) {
            replay::cancel_upload(uploads, admitted.order, now, hold);
        }
    }

    /// The owner claims booking `order` for issue (inside the section that checked for a Stop): from now on a Stop finds it issued.
    pub fn claim(&mut self, order: u64) {
        if self.holds(order) {
            self.claimed.insert(order);
        }
    }

    /// Whether booking `order` is still in the ledger: a Stop that cancelled it took it out, and its owner then no longer owns anything of the stream's record.
    pub fn holds(&self, order: u64) -> bool {
        self.admitted.iter().any(|admitted| admitted.order == order)
    }

    /// The first sample the ledger holds for booking `order` (a test reads it).
    #[cfg(test)]
    pub fn start_of(&self, order: u64) -> Option<i64> {
        self.admitted.iter().find(|admitted| admitted.order == order).map(|admitted| admitted.start)
    }

    /// The declared uploads of `device` (a test reads them).
    #[cfg(test)]
    pub fn uploads_of(&self, device: usize) -> Vec<Upload> {
        self.uploads.get(&device).cloned().unwrap_or_default()
    }

    /// Whether a Stop at `now` counts `admitted` as issued: claimed by its owner, or past its issue edge on the clock (an owner that has not claimed yet finds the Stop and does not issue; the Stop then
    /// bounds what was not radiated, the safe side). The one judgement of [`Admission::stop`] and [`Admission::issued_at`].
    fn issued(&self, admitted: &Admitted, now: i64, issue_lead: i64, instant: &impl Fn(i64) -> i64) -> bool {
        self.claimed.contains(&admitted.order) || !replay::unissued(instant(admitted.start), issue_lead, now)
    }

    /// The start (root tick, the latest) of the issued booking a Stop of `stream` at `now` finds, `None` when none was issued: the judgement of [`Admission::stop`], without its effects.
    pub fn issued_at(&self, stream: usize, now: i64, issue_lead: i64, instant: impl Fn(i64) -> i64) -> Option<i64> {
        self.admitted.iter().filter(|admitted| admitted.stream == stream && self.issued(admitted, now, issue_lead, &instant)).map(|admitted| instant(admitted.start)).max()
    }

    /// A Stop of `stream` at `now`: the bookings not yet issued (`replay::unissued`, `instant` the stream's clock) are cancelled, each freeing its own share of the link
    /// (`replay::cancel_upload`, in booking order), and every booking of the stream is over. Whether the Stop radiates: some booking was issued.
    pub fn stop(&mut self, stream: usize, now: i64, issue_lead: i64, hold: i64, instant: impl Fn(i64) -> i64) -> bool {
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.admitted).into_iter().partition(|admitted| admitted.stream == stream);
        self.admitted = rest;
        let (issued, cancelled): (Vec<_>, Vec<_>) = mine.into_iter().partition(|admitted| self.issued(admitted, now, issue_lead, &instant));
        for admitted in &issued {
            self.claimed.remove(&admitted.order);
        }
        let mut orders: Vec<(u64, usize)> = cancelled.iter().map(|admitted| (admitted.order, admitted.device)).collect();
        orders.sort_unstable();
        for (order, device) in orders {
            if let Some(uploads) = self.uploads.get_mut(&device) {
                replay::cancel_upload(uploads, order, now, hold);
            }
        }
        !issued.is_empty()
    }
}

/// The root tick of sample `start` on `clock`, saturating: the instant `Admission::stop` and `issued_at` judge a booking's issue edge by.
pub(super) fn instant_of(clock: Clock) -> impl Fn(i64) -> i64 {
    move |start| clock.try_instant(start).unwrap_or(i64::MAX)
}

/// The Stop window `W = T + N / rate` of a Replay stream whose clock has `ticks_per_sample` root ticks per sample, in root ticks (RM-16, RM-40): the one composition in the Provider.
pub(super) fn stop_window(core: &Core, terms: &ReplayTxTerms, ticks_per_sample: i64) -> i64 {
    replay::stop_window_ticks(core.tx_in_flight(), terms.tx_stop_held_samples, ezsdr_kernel::time::Rational::new(ticks_per_sample as u64, 1).expect("a positive ticks-per-sample"))
}

/// The reach of a Replay Stop at `now` on `clock`, none when it does not fit the clock (the Stop is refused); a Replay Stop has no host close margin.
pub(super) fn reach(core: &Core, terms: &ReplayTxTerms, clock: Clock, now: i64, at: Option<i64>) -> Option<StopReach> {
    // No clamp at sample 0 (the floor's snap has one): the reach is `max(s, at) + W` and its cut the sample at or after it, which a window past the origin keeps at or above 0 whatever the snap does below it.
    replay::stop_reach(now, at, stop_window(core, terms, clock.n), |t| clock.try_at_or_after(t), |k| clock.try_instant(k))
}

/// The earliest start of a Replay booking of `len` samples on `channels` ports of a stream on `clock`, decided at the receipt `now` (owner, 2026-12-09), after the stream's Stop term `stop` and the
/// device link's free instant `link`.
#[allow(clippy::too_many_arguments)]
pub(super) fn floor(
    core: &Core,
    terms: &ReplayTxTerms,
    clock: Clock,
    len: u64,
    channels: u64,
    now: i64,
    stop: Option<ReplayStop>,
    link: Option<i64>,
) -> Result<BookingFloor, replay::FloorRefusal<std::convert::Infallible>> {
    // The snap clamps at sample 0, as the Mock's: a receipt before the clock's origin is decided at the origin.
    replay::booking_floor(
        terms,
        crate::profile::DEVICE_LEAD_NS,
        len,
        core.description.repeat_max_samples,
        channels,
        now,
        stop.map(|stop| stop.bound),
        link,
        |ns| Ok(core.ticks(ns)),
        |t| clock.try_at_or_after(t).map(|k| k.max(0)),
        |k| clock.try_instant(k),
    )
}

/// The root ticks a cancelled upload still holds the link for: one chunk's link time (RM-40, `replay::chunk_hold_ns`).
pub(super) fn chunk_hold(core: &Core, terms: &ReplayTxTerms) -> i64 {
    core.ticks(replay::chunk_hold_ns(terms))
}

/// The declared upload time of `bytes` over the link (UR-28b's deadline is a multiple of it); the one place the owner reads `ezsdr_radio::replay::upload_ns`.
pub(super) fn declared_upload_ns(terms: &ReplayTxTerms, bytes: u64) -> i64 {
    replay::upload_ns(terms, bytes)
}

/// The earliest start the owner could still take at its claim, at device time `now` (RM-40, R3.4): the declared device lead only, with no Stop term, no link and no upload left to wait for. The one place the
/// issue edge composes the shared rule; the booking's own earliest start (`floor`) is the larger lead that this one is judged against.
pub(super) fn claim_floor(core: &Core, clock: Clock, now: i64) -> Option<replay::StartFloor> {
    // The lead joins the claim's tick before the one rounding (UR-28b: `now + device_lead` exactly at `at` is on time); `start_floor` would first snap `now` to a sample, which a lead that is not a whole number of samples turns into a late start.
    let floor = now.checked_add(core.device_lead())?;
    let k = clock.try_at_or_after(floor)?.max(0);
    clock.try_instant(k)?;
    Some(replay::StartFloor { floor, k })
}

/// A Replay Stop at `now` on stream `stream` of `clock`: what it decides for the stream's record and its Stop term (RM-16, RM-21, RM-40). `radiates`: a booking had been issued.
pub(super) fn stop_decision(earlier: Option<ReplayStop>, clock: Clock, radiates: bool, now: i64, reach: StopReach) -> replay::StopDecision {
    replay::stop_term(earlier, clock.domain, radiates, true, now, reach, clock.try_at_or_after(now).map(|k| k.max(0)))
}

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod arm_tests;
#[cfg(test)]
mod owner_tests;
#[cfg(test)]
mod rx_tests;
