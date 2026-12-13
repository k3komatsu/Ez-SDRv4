//! #147 step A, test-only (feature `old-record`): the booking record as it was on `main` 81505773, copied from `staging.rs` with its own
//! `Chain`, `Halted` and `Switch`, so the new record's verdicts can be compared with it (the shadow, the differential). Nothing else
//! calls it. One addition: [`Bookings::view`]. Removed in step B (#146).
#![allow(dead_code, clippy::all)]

use super::Regions;
use super::*;

/// One accepted booking's span on the stream's sample clock, and what may continue it (RM-15).
#[derive(Clone, PartialEq, Eq, Debug)]
struct Chain {
    /// The head's first sample.
    start: i64,
    /// The last piece's exclusive end; `i64::MAX` for a repeat. A Stop caps `front` only: `end` is read
    /// only with `join`, which a Stop clears.
    end: i64,
    /// The first samples of the joined pieces, in order: each is a join point the owner must not close at (RM-16). Empty
    /// for a head alone.
    joined: Vec<i64>,
    /// Exclusive: no other booking may start in `[start, front)`.
    front: i64,
    /// A booking at exactly `end` continues the chain.
    join: bool,
}

impl Chain {
    /// The last piece's first sample: the head's, or the newest joined piece's.
    fn last(&self) -> i64 {
        self.joined.last().copied().unwrap_or(self.start)
    }

    /// The head's exclusive end: the first joined piece's start, or the head's own end when no piece is joined.
    fn head_end(&self) -> i64 {
        self.joined.first().copied().unwrap_or(self.end)
    }

    /// A head of at most 32 samples before its first joined piece (RM-15). A repeat is never one (its end is `i64::MAX`). Pieces
    /// joined behind it do not lengthen it: the owner may have sent it as one closed device burst.
    fn short_head(&self) -> bool {
        self.head_end().checked_sub(self.start).is_some_and(|len| len <= PACKETS.min_open_first_send)
    }

    /// The front a short head's region keeps at a Stop (RM-16): each piece of at most 32 samples that starts below `handed` fronts at its
    /// own standalone front, and a longer piece behind the head, which the owner never sends, does not extend it.
    fn own_fronts(&self, handed: i64, gap: Option<i64>) -> i64 {
        let starts = std::iter::once(self.start).chain(self.joined.iter().copied());
        let ends = self.joined.iter().copied().chain(std::iter::once(self.end));
        starts
            .zip(ends)
            .filter(|&(s, e)| s < handed && e.checked_sub(s).is_some_and(|len| len <= PACKETS.min_open_first_send))
            .filter_map(|(s, e)| predicted_front(&PACKETS, gap, s, Some(e - s), false))
            .max()
            .unwrap_or(i64::MIN)
    }

    /// A standalone short head: one closed device burst (RM-15), with no piece joined behind it.
    fn closed_short(&self) -> bool {
        self.joined.is_empty() && self.short_head()
    }

    /// The chain once its head has left (a refused configure, a drop at dispatch, an abandon): `start` is the first piece's. A surviving head of at
    /// most 32 samples with no piece behind it is one closed device burst, so no later booking joins it (S2, UR-23); pieces left behind keep their
    /// regions: the front stays, and each piece's own front is kept as well.
    fn left_without_head(&mut self, gap: Option<i64>) {
        if self.closed_short() {
            self.join = false;
            self.front = predicted_front(&PACKETS, gap, self.start, Some(self.end - self.start), false).unwrap_or(self.front);
        } else if !self.joined.is_empty() {
            self.join = false;
            let starts = std::iter::once(self.start).chain(self.joined.iter().copied());
            let ends = self.joined.iter().copied().chain(std::iter::once(self.end));
            let pieces = starts.zip(ends).filter_map(|(s, e)| predicted_front(&PACKETS, gap, s, Some(e - s), false)).max().unwrap_or(self.front);
            self.front = self.front.max(pieces);
        }
    }
}

/// The first Stop or loss that came while a switch's boundary send was in flight, or before device time reached a sent switch's boundary:
/// the sample it took effect at (device time then), the sample a booking may start at after it, and the first sample the device did not
/// play (`i64::MAX` for a Stop, the loss sample for a loss). A later one keeps `stop` and takes the earlier `played`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Halted {
    at: i64,
    stop: i64,
    played: i64,
}

/// A repeat switch accepted and not yet settled (RM-37, note 47 §1.2): the Action that asked for it and the sample at which the new
/// waveform starts, chosen and taken at receipt; nothing moves it later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Switch {
    /// The Action that asked for the switch.
    pub id: ActionId,
    /// The first sample of the new waveform, on the stream's clock.
    pub boundary: i64,
    carried: Carried,
    halted: Option<Halted>,
}

/// The transmit bookings of one stream (RM-15, RM-16, RM-21), written once here; each Provider
/// keeps one per transmit stream. Two representations of the same accepted bookings: `until`
/// is the value rule in root ticks (today's `Busy`, unchanged), and the chains and the stop
/// region are the overlap rule in sample indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookings {
    /// The samples a closed short head's front keeps past its padded end ([`closed_short_gap`]); none until the stream's clock is known
    /// ([`Bookings::arm`]): an unarmed record refuses a finite short head rather than book it with no guard.
    gap: Option<i64>,
    until: Option<Until>,
    chains: Vec<Chain>,
    region: Option<(i64, i64)>,
    /// RM-41: the bound on [`Bookings::held_bytes`] a generated finite booking is refused at; none until the Provider sets it ([`Bookings::limit`]).
    bound: Option<u64>,
    /// RM-41's ledger: the generated finite bookings that still have a chargeable sample, by start. It never reads a chain: a booking adds its piece, a halt, an abandon, a drop, a
    /// refused or moved booking and a prune change it by starts and ends alone.
    pieces: BTreeMap<i64, Piece>,
    /// The sum of every kept piece's [`Piece::full`]: what [`Bookings::held_bytes`] starts from, so a receipt reads only the pieces that have started.
    total: u128,
    pending: Option<Switch>,
    /// The switch [`Bookings::settle_unresolved`] applied that a Stop was holding: a later loss before its boundary revisits it ([`Bookings::halt_at`]).
    early: Option<Switch>,
    settled: Vec<Settled>,
}

impl Bookings {
    /// A record whose stream's rate is not known yet: it refuses a short head until [`Bookings::arm`]. The value for a stream that books nothing.
    pub fn unarmed() -> Bookings {
        Bookings { gap: None, until: None, chains: Vec::new(), region: None, bound: None, pieces: BTreeMap::new(), total: 0, pending: None, early: None, settled: Vec::new() }
    }

    /// RM-41: the bound on the scheduled generated bytes ([`Bookings::held_bytes`]) at or past which a generated finite booking is refused. A record with none refuses nothing.
    pub fn limit(&mut self, bound: u64) {
        self.bound = Some(bound);
    }

    /// RM-41: the generated bytes of the accepted bookings not yet played at the receipt sample `now_k`: each piece charges its cf32 bytes from the later of its start and `now_k` up
    /// to its end, plus [`BOOKING_CHARGE`] while it has such a sample. The work is the pieces that started before `now_k` (one after the receipt's [`Bookings::prune`]).
    #[doc(hidden)]
    pub fn held_bytes(&self, now_k: i64) -> u64 {
        let started = self.started(now_k).map(|piece| piece.full() - piece.charge(now_k)).sum::<u128>();
        u64::try_from(self.total.saturating_sub(started)).unwrap_or(u64::MAX)
    }

    /// The pieces the ledger still keeps.
    #[doc(hidden)]
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// The pieces [`Bookings::held_bytes`] reads one by one at `now_k`.
    #[doc(hidden)]
    pub fn partial_pieces(&self, now_k: i64) -> usize {
        self.started(now_k).count()
    }

    /// The pieces with a sample before `now_k`: the ones [`Bookings::held_bytes`] reads one by one.
    fn started(&self, now_k: i64) -> impl Iterator<Item = &Piece> {
        self.pieces.range(..now_k).map(|(_, piece)| piece)
    }

    fn add_piece(&mut self, piece: Piece) {
        self.total = self.total.saturating_add(piece.full());
        // Pieces are disjoint (each lies inside a chain's footprint or a Stop's region), so no start is held twice; a duplicate would leave its share in `total` for good.
        let replaced = self.pieces.insert(piece.start, piece);
        debug_assert!(replaced.is_none(), "a piece is already held at {}", piece.start);
    }

    /// RM-41: the owner abandons the finite booking that ends at `e` and sends nothing past `stop`, its close front: the piece that holds the booking's last sample ends there if it ends
    /// later. Pieces joined behind it are other bookings and stay.
    pub(super) fn clip_piece(&mut self, e: i64, stop: i64) {
        if let Some(piece) = self.pieces.range(..e).next_back().map(|(_, piece)| *piece).filter(|piece| piece.start < stop && piece.end > stop) {
            self.end_piece(piece, stop);
        }
    }

    /// RM-41: a booking the owner moved at dispatch to `start`, whose piece a prune retired before the move (the move adds nothing back, and a halt never leaves a booking to move), is charged again
    /// there at its whole length: it is scheduled ahead again. A booking whose piece moved with it, an input and a repeat change nothing.
    pub fn restore_piece(&mut self, start: i64, len: Option<i64>, generated: Option<u64>) {
        if let (Some(w), Some(len), false) = (generated, len, self.pieces.contains_key(&start)) {
            self.add_piece(Piece { start, end: start + len, w });
        }
    }

    fn take_piece(&mut self, start: i64) -> Option<Piece> {
        let piece = self.pieces.remove(&start)?;
        self.total = self.total.saturating_sub(piece.full());
        Some(piece)
    }

    /// RM-41: a halt or an abandon whose first free sample is `stop` cancels the pieces that start in `[stop, until)` and ends the one that spans `stop` there. `until` is the first
    /// start of a booking the cut leaves alone (an abandon keeps the chains from `stop` on that it did not cancel); a Stop passes `i64::MAX`.
    fn cut_pieces(&mut self, stop: i64, until: i64) {
        let cancelled: Vec<i64> = self.pieces.range(stop..until).map(|(start, _)| *start).collect();
        for start in cancelled {
            self.take_piece(start);
        }
        if let Some(piece) = self.pieces.range(..stop).next_back().map(|(_, piece)| *piece).filter(|piece| piece.end > stop) {
            self.end_piece(piece, stop);
        }
    }

    /// Ends `piece` at `stop`.
    fn end_piece(&mut self, piece: Piece, stop: i64) {
        self.take_piece(piece.start);
        self.add_piece(Piece { end: stop, ..piece });
    }

    /// Sets the samples a closed short head's front keeps past its padded end, [`closed_short_gap`] of the stream's clock. The rate is fixed
    /// for a Run (RM-27), so this is called where the stream's clock is registered; a later call replaces the gap.
    pub fn arm(&mut self, gap: i64) {
        self.gap = Some(gap);
        self.early = None;
    }

    /// A booking accepted, after any booking-time move: its exclusive end in root ticks, or `None`
    /// for a repeat. The later end counts, and an open repeat stays open.
    pub fn book(&mut self, end: Option<i64>) {
        self.until = match (self.until, end) {
            (Some(Until::Open), _) | (_, None) => Some(Until::Open),
            (Some(Until::At(old)), Some(end)) => Some(Until::At(old.max(end))),
            (None, Some(end)) => Some(Until::At(end)),
        };
    }

    /// A `Stop`, a loss or `Provider::stop` taking effect, with `bound` its [`stop_bound`] in root
    /// ticks (RM-16): the stream is busy until `bound` at the latest, and no later than a booked end
    /// already there. An idle stream stays idle.
    pub fn stop(&mut self, bound: i64) {
        self.until = match self.until {
            None => None,
            Some(Until::Open) => Some(Until::At(bound)),
            Some(Until::At(end)) => Some(Until::At(end.min(bound))),
        };
    }

    /// RM-21: a value received at `receipt` is staged only when the stream is not busy, that is
    /// when its last booked end is at or before the receipt.
    pub fn stageable(&self, receipt: i64) -> Result<(), Refusal> {
        stageable(self.until, receipt)
    }

    /// RM-21: the last booked end of the stream (the value rule), the part of the record [`Staging::set`] reads.
    pub fn until(&self) -> Option<Until> {
        self.until
    }

    /// RM-15 (the receipt rule): a booking of `len` samples at `start` (`None` for a repeat),
    /// received at root tick `now`. `join_by(e)` is the root tick by which a booking at `e` must be
    /// received to continue a chain that ends at `e`. A booking whose region meets an accepted one
    /// is refused, so the one received second loses; a contiguous booking in time joins its chain.
    /// `horizon` is [`handover_horizon`] at `now`: a booking that starts before an accepted chain
    /// the owner may already have handed ([`Bookings::may_be_handed`]) is refused too. The caller has run
    /// [`Bookings::prune`] at this receipt: a switch due by `now` is applied by then, and `accept` reads only the chains and the region.
    pub fn accept(&mut self, start: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64, receipt: Receipt) -> Result<(), Overlap> {
        let join = self.joinable(start, len, now, &join_by);
        let front = predicted_front(&PACKETS, self.gap, start, len, join.is_some()).ok_or(Overlap::Booking)?;
        let early = self.chains.iter().any(|c| start < c.start && self.may_be_handed(c, now, horizon, &join_by));
        if self.meets(start, front, join) {
            return Err(Overlap::Booking);
        }
        if early {
            return Err(Overlap::Handed);
        }
        // RM-41, after RM-15's verdicts: a generated finite booking is refused when the stream already holds the bound. A repeat and an input are never counted.
        let piece = len.zip(receipt.generated).map(|(len, w)| Piece { start, end: start + len, w });
        if let (Some(bound), Some(_)) = (self.bound, piece) {
            let held = self.held_bytes(receipt.now_k);
            if held >= bound {
                return Err(Overlap::Booked { held, bound });
            }
        }
        let end = len.map_or(i64::MAX, |len| start + len);
        match join {
            Some(i) => {
                let chain = &mut self.chains[i];
                chain.end = end;
                chain.front = front;
                chain.joined.push(start);
            }
            None => self.chains.push(Chain { start, end, joined: Vec::new(), front, join: len.is_some_and(|len| len > PACKETS.min_open_first_send) }),
        }
        if let Some(piece) = piece {
            self.add_piece(piece);
        }
        Ok(())
    }

    /// RM-16 (the owner's close, UR-23): whether a booking can still continue the chain at sample `e`, read at root tick `now`:
    /// a piece joined at `e` is accepted and not yet sent (the head's own start counts while no piece is joined), or a chain with
    /// `join` ends at `e` and `now` is at or before `join_by(e)`.
    pub fn continuation_open(&self, e: i64, now: i64, join_by: impl Fn(i64) -> i64) -> bool {
        self.chains.iter().any(|c| c.join && ((c.joined.is_empty() && c.start == e) || c.joined.contains(&e) || (c.end == e && now <= join_by(e))))
    }

    /// RM-15, UR-22: the owner abandons the finite booking that ends at `e`. The chain that holds its last sample `e - 1` takes no join from now on and keeps
    /// the abandoned piece's footprint (KL-39); the pieces joined behind it, accepted before the abandon was known, are a chain of their own from `e`, by the
    /// rule for a head that leaves ([`Chain::left_without_head`]). The chain is found by the samples it holds below its front, not by a join point (a receipt's
    /// [`Bookings::prune`] drops those) or its end: a chain a Stop cut has its front at the cut, below the samples of a booking received after it. No such
    /// chain: the record is unchanged.
    pub fn end_finite(&mut self, e: i64) {
        let gap = self.gap;
        let Some(c) = self.chains.iter_mut().find(|c| c.start < e && e <= c.end && e < c.front) else { return };
        let joinable = std::mem::replace(&mut c.join, false);
        if c.end == e {
            return;
        }
        let mut behind = c.joined.split_off(c.joined.partition_point(|&j| j < e));
        behind.retain(|&j| j != e);
        let abandoned = c.last();
        let mut rest = Chain { start: e, end: c.end, joined: behind, front: c.front, join: joinable };
        c.end = e;
        c.front = predicted_front(&PACKETS, gap, abandoned, Some(e - abandoned), abandoned != c.start).unwrap_or(c.front);
        rest.left_without_head(gap);
        self.chains.push(rest);
    }

    /// RM-16 (the owner's close at `e`): the chain that ends at `e` with `join` no longer takes a booking, so one received later is refused by [`Bookings::accept`]. Returns its front.
    pub fn close(&mut self, e: i64) -> Option<i64> {
        let chain = self.chains.iter_mut().find(|c| c.join && c.end == e)?;
        chain.join = false;
        Some(chain.front)
    }

    /// RM-15, RM-16: the first sample at or after `k` that no accepted region holds, except a join
    /// point: a booking at the end of a chain with `join` may continue it if received at `now`,
    /// that is `now <= join_by(k)`. Only a booking with a length (`joins`) can continue a chain.
    /// A sample before a chain the owner may already have handed (see [`Bookings::accept`]) is not
    /// free either, so the scan moves past that chain. `None` when an open repeat holds every sample from there on.
    pub fn first_free(&self, mut k: i64, joins: bool, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        while let Some(front) = self.held_until(k, joins, now, &join_by, horizon) {
            if front == i64::MAX {
                return None;
            }
            k = front;
        }
        Some(k)
    }

    /// RM-15 (note 47 stage 5, §2): the first sample at or after `from` at which a booking of `len` fits: [`Bookings::first_free`], then
    /// its full front tested against the accepted regions (a joined end excepted), jumping past each region the front meets, until none
    /// is met. The one placement rule. `None` only when an open repeat holds the rest of the stream or the front does not fit the clock.
    pub fn place(&self, mut from: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        loop {
            let k = self.first_free(from, len.is_some(), now, &join_by, horizon)?;
            let join = self.joinable(k, len, now, &join_by);
            match self.met_front(k, predicted_front(&PACKETS, self.gap, k, len, join.is_some())?, join) {
                Some(i64::MAX) => return None,
                Some(next) => from = next,
                None => return Some(k),
            }
        }
    }

    /// RM-15 (note 47 stage 5, §2): where an untimed booking received at `now` starts: from `max(at, ordinary)`, where `at` is the
    /// Kernel's instant and `ordinary` the earliest sample the device can take at receipt, placed by [`Bookings::place`]. The one
    /// untimed decision for both Providers, which book it with [`Bookings::accept`] after their own checks; the late policy is not
    /// consulted. `None` only when an open repeat holds the rest of the stream or the front does not fit the clock.
    pub fn place_untimed(&self, at: i64, ordinary: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        self.place(at.max(ordinary), len, now, join_by, horizon)
    }

    /// RM-16 (F36, note 47 stage 5, §2): a timed booking at `at` whose region meets only the Stop region moves to the first sample
    /// [`Bookings::place`] finds past it. One that meets an accepted chain stays at `at`, so [`Bookings::accept`] refuses it. `Err`
    /// when no sample is free.
    pub fn region_move(&self, at: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Result<i64, Overlap> {
        let join = self.joinable(at, len, now, &join_by);
        let front = predicted_front(&PACKETS, self.gap, at, len, join.is_some()).ok_or(Overlap::Booking)?;
        if self.chain_front(at, front, join).is_some() || self.region_met(at, front).is_none() {
            return Ok(at);
        }
        self.place(at, len, now, join_by, horizon).ok_or(Overlap::Booking)
    }

    /// RM-15, RM-16 (note 47 stage 5, §2): moves the chain head `old` for an untimed burst at dispatch, to the first sample
    /// [`Bookings::place`] finds from `from`. The head's own span is removed before placing, so it does not block itself, and no
    /// hand-over horizon or join applies (the owner hands in start order, and nothing is received at dispatch). A joined piece that
    /// is not a head is refused (D24). Returns the new start, or `None` with the record unchanged.
    pub fn move_untimed(&mut self, old: i64, from: i64, len: Option<i64>) -> Option<i64> {
        self.move_head(old, len, |bookings| bookings.place(from, len, i64::MAX, |_| i64::MIN, i64::MIN))
    }

    /// Advances the record to the receipt's sample `now_k` (RM-13's switch, note 47 m3), then drops the
    /// chains and the region whose fronts are at or before `now_k`, the first sample at or
    /// after the receipt. A booking received from then on starts at or after `now_k` (an on-time
    /// start is at least the lead after its receipt, a late one moves to the ordinary bound), and
    /// its join deadline has passed for any chain that ends before `now_k`, so none of them blocks it.
    /// Every receipt calls it first, so a booking never sees a sent switch that its boundary has passed.
    pub fn prune(&mut self, now_k: i64) {
        self.advance(now_k);
        self.chains.retain(|c| c.front > now_k);
        // RM-41: a piece whose last sample has played charges nothing any more: it leaves from the front, so a rolling join keeps only what is chargeable.
        while let Some(at) = self.pieces.first_key_value().filter(|(_, piece)| piece.end <= now_k).map(|(at, _)| *at) {
            self.take_piece(at);
        }
        // A join point the device has passed can no longer be continued; the newest stays, since `last` reads it.
        for c in &mut self.chains {
            let last = c.joined.last().copied();
            c.joined.retain(|&j| j > now_k || Some(j) == last);
        }
        if self.region.is_some_and(|(_, front)| front <= now_k) {
            self.region = None;
        }
    }

    /// RM-16 (a Stop taking effect at the sample `t`, with `stop` the first sample a booking may
    /// start at after it): every kept chain's front is capped at `stop` unless it is a short head
    /// (at most 32 samples before its first joined piece), which is capped at `stop` or its pieces' own
    /// fronts ([`Chain::own_fronts`]), whichever is later; no chain joins
    /// any more, and bookings starting at or after `t` are cancelled. A cancelled booking may already
    /// be handed, so a Stop that cancels one starting before `stop` adds the region `[t, stop)` (hulled
    /// with an earlier region), and a cancelled short head that starts below the handed cursor's bound
    /// (`stop - STOP_FRONT`) reaches the own fronts of its short pieces that start below that bound. A Stop that cancels nothing adds no region. A booking starting at or after
    /// `stop` was never handed (the handed cursor is at most `stop - STOP_FRONT`), so it adds nothing.
    pub fn halt(&mut self, t: i64, stop: i64) {
        self.halt_played(t, stop, i64::MAX);
    }

    /// [`Bookings::halt`] of a halt that played the samples before `played` only (a loss: its sample; the Mock's Stop: its payload cut). A
    /// pending switch is settled by what became of its boundary send ([`Bookings::settle_halted`]); while that send is in flight the halt
    /// waits for its result ([`Bookings::carried`]).
    pub fn halt_played(&mut self, t: i64, stop: i64, played: i64) {
        self.halt_at(t, t, stop, played);
        self.cut_pieces(stop, i64::MAX);
    }

    /// [`Bookings::halt_played`] of a halt whose chain cut `t` is not device time `at`, the sample the halt took effect at (the owner's abandon:
    /// it cuts at its cursor, which is past device time): a pending switch waits for device time to reach its boundary by `at`.
    fn halt_at(&mut self, t: i64, at: i64, stop: i64, played: i64) {
        self.revisit_early(played);
        let pending = self.pending.take();
        // The handed cursor is at most `handed` (RM-16): a cancelled short head that starts below it may have been handed
        // as one send, so the region reaches the own fronts of its short pieces below it (`own_fronts`), not only `stop`.
        let handed = stop - STOP_FRONT;
        let cut = self.chains.iter().filter(|c| c.start >= t && c.start < stop).map(|c| if c.start < handed && c.short_head() { c.own_fronts(handed, self.gap).max(stop) } else { stop }).max();
        self.chains.retain(|c| c.start < t);
        let gap = self.gap;
        for c in &mut self.chains {
            // A kept short head was handed as one send, which a Stop does not recall: it keeps its own front, not a longer piece's.
            c.front = c.front.min(if c.short_head() { stop.max(c.own_fronts(handed, gap)) } else { stop });
            c.join = false;
        }
        if let Some(switch) = pending {
            let halted = switch.halted.map_or(Halted { at, stop, played }, |first| Halted { at: first.at.max(at), stop: first.stop, played: first.played.min(played) });
            self.pending = Some(Switch { halted: Some(halted), ..switch });
            self.settle_halt();
        }
        if let Some(front) = cut {
            self.region = Some(match self.region {
                Some((start, region_front)) => (start.min(t), region_front.max(front)),
                None => (t, front),
            });
        }
    }

    /// RM-37 (the repeat switch): accepts, for the action `id`, a switch whose new waveform starts at `boundary`, received at the
    /// sample `now_k`: pending until device time reaches the boundary. Refused, and nothing is pending, unless a repeat is playing (its
    /// chain has no end and no front yet, and it started at or before `now_k`), no other switch is pending, and that repeat has
    /// `started` (UR-38). The caller chooses `boundary` ([`TxBook::switch_boundary`]).
    pub fn switch(&mut self, id: ActionId, boundary: i64, now_k: i64, started: bool, carried: Carried) -> Result<(), SwitchRefusal> {
        self.advance(now_k);
        if !self.chains.iter().any(|c| c.end == i64::MAX && c.front == i64::MAX && c.start <= now_k) {
            return Err(SwitchRefusal::NoPlayingRepeat);
        }
        if self.pending.is_some() {
            return Err(SwitchRefusal::PendingSwitch);
        }
        if !started {
            return Err(SwitchRefusal::NotStarted);
        }
        self.pending = Some(Switch { id, boundary, carried, halted: None });
        Ok(())
    }

    /// RM-37: the executor issued a send of the booking `id`. When the booking is the pending switch's and none of it was issued, the send carries the
    /// sample at its boundary and is in flight.
    pub fn issued(&mut self, id: ActionId) {
        if let Some(switch) = self.pending.as_mut().filter(|switch| switch.id == id && switch.carried == Carried::Unissued) {
            switch.carried = Carried::InFlight;
        }
    }

    /// RM-37: the send of the booking `id` that was in flight as its boundary send came back with `carried` (`Sent`, `Unissued` for none taken,
    /// `Unknown` for an exception); a send of any other booking, or a later send of the switch's, changes nothing. A Stop or loss that came while
    /// it was in flight settles the pending switch now.
    pub fn carried(&mut self, id: ActionId, carried: Carried) {
        let Some(switch) = self.pending.filter(|switch| switch.id == id && switch.carried == Carried::InFlight) else { return };
        self.pending = Some(Switch { carried, ..switch });
        self.settle_halt();
    }

    /// RM-37: a loss at the sample `played` after a halt already ended the streams: a switch still waiting on that halt keeps the earlier of
    /// the two samples (the earliest loss decides what was played), and is cancelled now when the sample at its boundary was not played.
    pub fn lose(&mut self, played: i64) {
        self.revisit_early(played);
        if let Some(halted) = self.pending.as_mut().and_then(|switch| switch.halted.as_mut()) {
            halted.played = halted.played.min(played);
            self.settle_halt();
        }
    }

    /// RM-37: a loss that played less than the sample at an applied switch's boundary settles it as it would a switch the loss found pending: the one rule of
    /// both entry points of a loss ([`Bookings::halt_played`], [`Bookings::lose`]).
    fn revisit_early(&mut self, played: i64) {
        if let Some(early) = self.early.take_if(|early| early.boundary >= played) {
            self.settle_halted(early, Carried::Sent, i64::MAX, played);
        }
    }

    /// UR-22: the pending switch `id` takes the boundary `to`, past the gap of the repeat it replaces.
    pub fn move_switch(&mut self, id: ActionId, to: i64) {
        if let Some(switch) = self.pending.as_mut().filter(|switch| switch.id == id) {
            switch.boundary = to;
        }
    }

    /// The Action of the switch that is still pending, if any.
    pub fn pending_switch(&self) -> Option<ActionId> {
        self.pending.map(|switch| switch.id)
    }

    /// RM-37: the Provider writes its Manifest: a boundary send still in flight has no owner left to report its result, so the switch settles
    /// as one whose send ended in an exception ([`Bookings::carried`]): uncertain. A sent switch that a Stop is holding until device time reaches
    /// its boundary is applied: nothing says the device did not play it. (One that a halt's bound at or before the boundary cancelled is not pending.)
    pub fn settle_unresolved(&mut self) {
        let Some(switch) = self.pending.take_if(|switch| switch.carried == Carried::InFlight || (switch.carried == Carried::Sent && switch.halted.is_some())) else { return };
        match switch.halted {
            Some(halted) if switch.carried == Carried::Sent => {
                self.early = Some(switch);
                self.apply(switch, halted.stop, SwitchOutcome::Applied)
            }
            _ => self.settled.push(Settled { id: switch.id, outcome: SwitchOutcome::Uncertain, boundary: switch.boundary }),
        }
    }

    /// RM-37: settles the pending switch that a halt reached ([`Bookings::halt_played`]), unless it still waits: for the result of its boundary
    /// send, or, a sent switch whose boundary the halt's bound is past and whose sample was played, for device time to reach the boundary
    /// ([`Bookings::advance`]), a loss at or before it ([`Bookings::lose`]) or the Manifest write ([`Bookings::settle_unresolved`]).
    fn settle_halt(&mut self) {
        let Some((switch, halted)) = self.pending.and_then(|switch| Some((switch, switch.halted?))) else { return };
        let waits = switch.boundary < halted.stop
            && match switch.carried {
                Carried::InFlight => true,
                Carried::Sent => halted.at < switch.boundary && switch.boundary < halted.played,
                _ => false,
            };
        if !waits {
            self.pending = None;
            self.settle_halted(switch, switch.carried, halted.stop, halted.played);
        }
    }

    /// RM-37: settles `switch` at a Stop or loss with the bound `stop` (the first sample a booking may start at after it) that played the
    /// samples before `played`, by what became of its boundary send `carried` (the Stop's reach is on the chains already). A bound at or before
    /// the boundary cancels it; otherwise it is applied, and its new repeat is cut at the bound like any other (the samples handed are not
    /// recalled, RM-16), when the device took the sample at the boundary and played it, uncertain when the send ended in an exception, and
    /// cancelled when the sample was not taken or not played.
    fn settle_halted(&mut self, switch: Switch, carried: Carried, stop: i64, played: i64) {
        let outcome = match carried {
            _ if switch.boundary >= stop => SwitchOutcome::Cancelled,
            Carried::Unknown => SwitchOutcome::Uncertain,
            Carried::Sent if switch.boundary < played => SwitchOutcome::Applied,
            _ => SwitchOutcome::Cancelled,
        };
        if outcome == SwitchOutcome::Cancelled {
            self.settled.push(Settled { id: switch.id, outcome, boundary: switch.boundary });
        } else {
            self.apply(switch, stop, outcome);
        }
    }

    /// RM-37: a Provider's loss or F8 recovery that ends the repeat cancels the pending switch. Returns whether one was pending.
    pub fn cancel_switch(&mut self) -> bool {
        match self.pending.take() {
            Some(switch) => {
                self.settled.push(Settled { id: switch.id, outcome: SwitchOutcome::Cancelled, boundary: switch.boundary });
                true
            }
            None => false,
        }
    }

    /// RM-15, RM-16, RM-37 (UR-22): the owner abandons a repeat at the handed cursor `cursor_k`, the first sample the device has nothing
    /// past; `bound` is `cursor_k + STOP_FRONT` in root ticks. The abandoned repeat and the switch replacing it are reached, and a booking
    /// received after a Stop is not (#80):
    /// - a pending switch whose boundary is at or after the cursor never starts and is cancelled (an applied one cannot be: it applied
    ///   only once its boundary send was taken, so the cursor is past its boundary). A pending one before the cursor is settled by what
    ///   became of its boundary send, cut at `cursor_k + STOP_FRONT` (`s`), as a Stop there would settle it ([`Bookings::halt`]);
    /// - a chain starting in `[cursor_k, s)` goes, with the region a Stop at the cursor leaves ([`Bookings::halt`]); the last repeat chain
    ///   starting before the cursor keeps the footprint `[start, s)` (RM-15), whatever front an applied switch gave it;
    /// - a chain starting at or after `s` (a booking received after a Stop) is kept as it is, and the value rule is capped at `bound` only
    ///   when none is.
    ///
    /// The one switch the record can hold replaces the abandoned repeat: a switch is accepted only on the repeat that plays and has
    /// started on the device (UR-38), so no switch waits on a later repeat behind the abandoned one, and none is reached by mistake.
    ///
    /// The abandon is a halt at device time `now_k`, not at the cursor, which the chains are cut at: a sent switch whose boundary device time
    /// has not reached waits like one a Stop holds ([`Bookings::halt_played`]), and is not among the switches returned.
    ///
    /// Returns the switches it settled, as settled.
    pub fn abandon(&mut self, cursor_k: i64, now_k: i64, bound: i64) -> Vec<Settled> {
        let stop = close_front(cursor_k, CLOSE_SAMPLES, CLOSE_GAP);
        let mut settled = Vec::new();
        if let Some(switch) = self.pending {
            settled.push(switch.id);
            if switch.boundary >= cursor_k {
                self.cancel_switch();
            }
        }
        let (later, kept): (Vec<Chain>, Vec<Chain>) = std::mem::take(&mut self.chains).into_iter().partition(|c| c.start >= stop);
        self.chains = kept;
        self.halt_at(cursor_k, now_k, stop, i64::MAX);
        self.cut_pieces(stop, later.iter().map(|c| c.start).min().unwrap_or(i64::MAX));
        // RM-15: the abandon's footprint `[start, s)` holds whatever a waiting switch later becomes, not an earlier Stop's bound.
        if let Some(Switch { halted: Some(halted), .. }) = self.pending.as_mut() {
            halted.stop = stop;
        }
        if let Some(repeat) = self.chains.iter_mut().filter(|c| c.end == i64::MAX && c.start < cursor_k).max_by_key(|c| c.start) {
            repeat.front = stop;
        }
        if later.is_empty() {
            self.stop(bound);
        }
        self.chains.extend(later);
        self.settled.iter().filter(|s| settled.contains(&s.id)).copied().collect()
    }

    /// RM-37: at the sample `now_k`, applies a pending switch whose boundary send the device took and whose boundary has been reached (the
    /// old repeat ends there and the new one begins). One whose send is not issued, in flight or in doubt waits for the Stop, loss or abandon
    /// that settles it. [`Bookings::prune`] and [`Bookings::switch`] run it first; [`Bookings::halt`] settles a pending switch itself.
    pub fn advance(&mut self, now_k: i64) {
        // Device time at the boundary: no loss can come before it any more.
        self.early = self.early.filter(|early| early.boundary > now_k);
        if let Some(switch) = self.pending.filter(|s| s.carried == Carried::Sent && s.boundary <= now_k) {
            self.pending = None;
            self.apply(switch, switch.halted.map_or(i64::MAX, |halted| halted.stop), SwitchOutcome::Applied);
        }
    }

    /// The switches settled since the last call, in the order they were settled. The Provider writes them to its record.
    pub fn take_settled(&mut self) -> Vec<Settled> {
        std::mem::take(&mut self.settled)
    }

    /// The old repeat's region ends at the switch's boundary, and the new one begins there with the given front.
    fn apply(&mut self, switch: Switch, front: i64, outcome: SwitchOutcome) {
        for c in self.chains.iter_mut().filter(|c| c.end == i64::MAX && c.start < switch.boundary) {
            c.front = c.front.min(switch.boundary);
        }
        self.chains.push(Chain { start: switch.boundary, end: i64::MAX, joined: Vec::new(), front, join: false });
        self.settled.push(Settled { id: switch.id, outcome, boundary: switch.boundary });
    }

    /// RM-14, UR-23: a chain head that host lateness moves at dispatch, from `old` to `new` with its length `len` (`None` for a
    /// repeat). The moved region is tested against every other chain, the Stop region and the head's joined pieces (M4), and
    /// leaves `old`; a refused move leaves the chains as they were (the caller then calls [`Bookings::drop_piece`]) and takes the booking's piece out of RM-41's ledger. A head that
    /// [`Bookings::prune`] has already dropped is tested and inserted the same way. A joined piece that is
    /// not a chain's head is not moved here: the record does not reframe its chain (host lateness, RM-16).
    pub fn move_start(&mut self, old: i64, new: i64, len: Option<i64>) -> Result<(), Overlap> {
        // The hand-over horizon of `accept` does not apply: the owner hands in start order, so no chain after the moved head was handed before it.
        self.move_head(old, len, |bookings| (!bookings.meets(new, predicted_front(&PACKETS, bookings.gap, new, len, false)?, None)).then_some(new)).map(|_| ()).ok_or(Overlap::Booking)
    }

    /// RM-14, RM-15, D24: takes the chain head `old` out of the record and puts it back at the start that `place` returns, with its
    /// length and join point: the one rewrite both dispatch moves share. `place` sees the record without the head, and `None` refuses
    /// the move, which leaves the chains unchanged and takes the booking's piece out of RM-41's ledger (the Provider rejects it). A joined piece that is not a head cannot move, so it is refused.
    fn move_head(&mut self, old: i64, len: Option<i64>, place: impl FnOnce(&Bookings) -> Option<i64>) -> Option<i64> {
        let head = self.chains.iter().position(|c| c.start == old);
        if head.is_none() && self.chains.iter().any(|c| c.start < old && old <= c.last()) {
            // The Provider rejects the booking: it leaves the ledger.
            self.take_piece(old);
            return None;
        }
        let saved = self.chains.clone();
        let join = head.is_some_and(|i| self.chains[i].join && self.chains[i].last() == old);
        if let Some(i) = head {
            self.remove_head(i, old, len);
        }
        let gap = self.gap;
        let placed = place(self).and_then(|start| Some((start, predicted_front(&PACKETS, gap, start, len, false)?)));
        let Some((start, region_front)) = placed else {
            self.chains = saved;
            self.take_piece(old);
            return None;
        };
        self.chains.push(Chain { start, end: len.map_or(i64::MAX, |len| start + len), joined: Vec::new(), front: region_front, join });
        // RM-41: the piece moves with its booking at the length the ledger holds (a halt-clipped piece stays clipped); a piece the ledger no longer holds (a prune took it; a halt never leaves a booking to move) is added back by [`Bookings::restore_piece`], which the Provider's [`TxBook`] move calls.
        if let Some(piece) = self.take_piece(old) {
            self.add_piece(Piece { end: start + (piece.end - piece.start), start, ..piece });
        }
        Some(start)
    }

    /// RM-15 (C6): a booking refused at dispatch leaves the overlap rule: its head's region goes, its joined pieces keep
    /// theirs, and its end stays in the value rule (`book` was not undone). RM-41: its piece leaves the ledger too, a joined piece that is not a head included.
    pub fn drop_piece(&mut self, start: i64, len: Option<i64>) {
        if let Some(i) = self.chains.iter().position(|c| c.start == start) {
            self.remove_head(i, start, len);
        }
        self.take_piece(start);
    }

    /// The chain at `i` without its head of length `len` at `old`: its joined pieces keep their span from the first piece on. A
    /// surviving head of at most 32 samples with no piece behind it is one closed device burst (RM-15), so no later booking joins it
    /// (S2, UR-23). Pieces left behind keep their regions: the front stays, and each piece's own front is kept as well.
    fn remove_head(&mut self, i: usize, old: i64, len: Option<i64>) {
        let gap = self.gap;
        match len {
            Some(len) if self.chains[i].last() != old => {
                let c = &mut self.chains[i];
                c.start = old + len;
                c.joined.retain(|&j| j > c.start);
                c.left_without_head(gap);
            }
            _ => {
                self.chains.remove(i);
            }
        }
    }

    /// RM-15, RM-16: whether `[start, front)` meets an accepted chain other than `skip`, or the Stop's region. The receipt rule
    /// ([`Bookings::accept`]) and a dispatch-time move ([`Bookings::move_start`]) both judge a region by it.
    fn meets(&self, start: i64, front: i64, skip: Option<usize>) -> bool {
        self.met_front(start, front, skip).is_some()
    }

    /// The largest front of the accepted regions that `[start, front)` meets (the chains other than `skip`, and the Stop's region), if any.
    fn met_front(&self, start: i64, front: i64, skip: Option<usize>) -> Option<i64> {
        self.chain_front(start, front, skip).into_iter().chain(self.region_met(start, front)).max()
    }

    /// The largest front of the chains other than `skip` that `[start, front)` meets, if any.
    fn chain_front(&self, start: i64, front: i64, skip: Option<usize>) -> Option<i64> {
        self.chains.iter().enumerate().filter(|(i, c)| Some(*i) != skip && c.start < front && start < c.front).map(|(_, c)| c.front).max()
    }

    /// The front of the Stop's region, if `[start, front)` meets it.
    fn region_met(&self, start: i64, front: i64) -> Option<i64> {
        self.region.filter(|&(s, f)| s < front && start < f).map(|(_, f)| f)
    }

    /// The chain that a booking of `len` at `start`, received at `now`, continues: one with `join` that ends at `start`, while
    /// `now <= join_by(start)` (RM-16). Only a booking with a length can continue a chain.
    fn joinable(&self, start: i64, len: Option<i64>, now: i64, join_by: &impl Fn(i64) -> i64) -> Option<usize> {
        len.and_then(|_| self.chains.iter().position(|c| c.join && c.end == start && now <= join_by(start)))
    }

    /// RM-15 (note 47 stage 5 §1.3): whether the owner may already have handed chain `c` to the device when a booking is received at
    /// `now`. Its start must lie below `horizon`. It cannot have reached the device while a joinable chain that ends before it is
    /// still open to a join (`now <= join_by(end)`): the owner holds that device burst until its join deadline (`tx.rs`, `continuation_open`).
    fn may_be_handed(&self, c: &Chain, now: i64, horizon: i64, join_by: &impl Fn(i64) -> i64) -> bool {
        may_have_handed(c.start, horizon, || self.chains.iter().any(|x| x.join && x.end <= c.start && now <= join_by(x.end)))
    }

    /// The front of the accepted region that holds `k`, if any; a join point (the end of a chain
    /// with `join`, received at `now` on time) is not held.
    fn held_until(&self, k: i64, joins: bool, now: i64, join_by: &impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        self.chains
            .iter()
            .filter(|c| c.start <= k && k < c.front && !(joins && c.join && c.end == k && now <= join_by(k)))
            .map(|c| c.front)
            .chain(self.chains.iter().filter(|c| k < c.start && self.may_be_handed(c, now, horizon, join_by)).map(|c| c.front))
            .chain(self.region.filter(|&(start, front)| start <= k && k < front).map(|(_, front)| front))
            .max()
    }
}

impl Bookings {
    /// The accepted regions `(start, front)` (the chains), sorted, and the Stop's region: what the shadow compares with the new record's [`Record::view`].
    pub fn view(&self) -> Regions {
        let mut regions: Vec<(i64, i64)> = self.chains.iter().map(|c| (c.start, c.front)).collect();
        regions.sort_unstable();
        (regions, self.region)
    }

    /// The end of every finite chain, for the probes of `continuation_open`.
    pub fn chain_ends(&self) -> Vec<i64> {
        self.chains.iter().map(|c| c.end).filter(|&e| e < i64::MAX).collect()
    }
}
