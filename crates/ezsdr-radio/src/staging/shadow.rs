//! #147 step A, test-only (feature `shadow`; the gate runs the Mock, UHD and parity suites with it as a separate command): today's record (`old.rs`, copied from `main`
//! 81505773) runs beside the new one behind the `Bookings` of both Providers. Every call goes to both, every return value is compared, and after each mutating call the probe set is
//! compared (the accepted regions' union, the Stop's region apart, `accept`/`region_move`/`first_free`/`place` at every region boundary, `continuation_open`, the ledger, the value
//! rule, the pending switch). A difference fails the test, except the #147 class: once the old record covers a sample the new record's regions and the Stop's region do not (it raised a
//! front past a halt's cap, took F3's wrong target or restored coverage a later halt removed), the old record is wrong from then on, so the comparison of that record stops and the test
//! name is logged. `EZSDR_SHADOW_LOG` names a file each counted event is appended to: `raise` and `switch_under_halt` (the comparison stopped; the second is Revision 3's owner-accepted divergence: a switch a halt reached settled applied or uncertain), `halt_t_decreases`, `halt_bound_decreases`,
//! `abandon_below_stop` (the grammar's assumptions) and `structure_on_ended` (a drop, an abandon, a close or a move aimed inside an ended region). Removed in step B (#146).

#![allow(missing_docs)]

use super::Regions;
use std::fmt::Debug;
use std::io::Write;

use super::*;

const ON_TIME: fn(i64) -> i64 = |_| i64::MAX;
const EXPIRED: fn(i64) -> i64 = |_| i64::MIN;

/// The record of a stream under test: the new record, today's beside it, and whether the old one is still compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shadow {
    old: old::Bookings,
    new: Record,
    live: bool,
    last_halt: Option<(i64, i64)>,
    /// A switch settled while a halt had reached it (design Revision 3: it adds no region, where today's record added `[b, reach)` as a chain a later halt cancels). From then on the two records
    /// may differ in the accepted regions or the Stop's region (A1, N1, T1, N4: the owner-accepted verdicts), and the first difference is logged as `switch_under_halt` and stops the comparison.
    under_halt: bool,
    /// The two records as they were when last probed: a call that changed neither (a Provider polls `issued` and `carried` in a loop) is not probed again.
    probed: String,
}

fn log(event: &str, call: &str) {
    let Some(path) = std::env::var_os("EZSDR_SHADOW_LOG") else { return };
    let name = std::thread::current().name().unwrap_or("?").to_owned();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{event}\t{call}\t{name}");
    }
}

/// The union of `regions` as sorted, merged, non-empty intervals.
fn union(mut regions: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    regions.retain(|&(s, f)| s < f);
    regions.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (s, f) in regions {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(f),
            _ => merged.push((s, f)),
        }
    }
    merged
}

/// Whether every interval of `inner` lies inside `outer` (both merged).
fn covered(inner: &[(i64, i64)], outer: &[(i64, i64)]) -> bool {
    inner.iter().all(|&(s, f)| outer.iter().any(|&(os, of)| os <= s && f <= of))
}

macro_rules! both {
    ($s:ident . $m:ident ( $($a:expr),* )) => {{
        let new = $s.new.$m($($a),*);
        if $s.live {
            let old = $s.old.$m($($a),*);
            $s.agree(stringify!($m), &old, &new);
        }
        new
    }};
}

macro_rules! mutate {
    ($s:ident . $m:ident ( $($a:expr),* )) => {{
        let (held, settled) = ($s.new.pending.is_some_and(|p| p.halted.is_some()), $s.new.settled.len());
        let new = $s.new.$m($($a),*);
        // A switch a halt reached settled without `Cancelled`: the one case where Revision 3's `apply` differs from today's (a halt call settles the switch it reaches in the same call).
        let halting = matches!(stringify!($m), "halt" | "halt_played" | "lose" | "abandon");
        $s.under_halt |= (held || halting) && $s.new.settled[settled.min($s.new.settled.len())..].iter().any(|s| s.outcome != SwitchOutcome::Cancelled);
        if $s.live {
            let old = $s.old.$m($($a),*);
            $s.agree(stringify!($m), &old, &new);
        }
        $s.after(stringify!($m));
        new
    }};
}

impl Shadow {
    pub fn unarmed() -> Shadow {
        Shadow { old: old::Bookings::unarmed(), new: Record::unarmed(), live: true, last_halt: None, under_halt: false, probed: String::new() }
    }

    fn agree<R: PartialEq + Debug>(&self, call: &str, old: &R, new: &R) {
        assert!(old == new, "shadow: `{call}` answers {new:?} where today's record answers {old:?}\n new: {:?}\n old: {:?}", self.new, self.old);
    }

    /// After a mutating call: the invariants of the new record, then the old record against it.
    fn after(&mut self, call: &str) {
        self.new.check();
        if !self.live {
            return;
        }
        let ((old_regions, old_stop), (new_regions, new_stop)) = (self.old.view(), self.new.view());
        let (old_union, new_union) = (union(old_regions), union(new_regions));
        if self.under_halt && (old_union != new_union || old_stop != new_stop) {
            log("switch_under_halt", call);
            self.live = false;
            return;
        }
        if old_union != new_union {
            let covering = union(new_union.iter().copied().chain(new_stop).collect());
            if covered(&old_union, &covering) {
                panic!("shadow: after `{call}` today's record covers {old_union:?} and the new one {new_union:?} (Stop's region {new_stop:?})\n new: {:?}\n old: {:?}", self.new, self.old);
            }
            log("raise", call);
            self.live = false;
            return;
        }
        assert!(old_stop == new_stop, "shadow: after `{call}` the Stop's region is {new_stop:?} where today's is {old_stop:?}");
        let state = format!("{:?}{:?}", self.new, self.old);
        if state != self.probed {
            self.probe(call);
            self.probed = state;
        }
    }

    /// The probe set, on clones: what a booking, a move, a placement, a join and the ledger would answer at every region boundary.
    fn probe(&self, call: &str) {
        let (regions, stop) = self.new.view();
        // shortcut: a record of more than 48 regions or 64 pieces is not probed (each probe clones both records), so a long run is compared by its calls only; revisit when a suite runs one past it.
        if regions.len() > 48 || self.new.piece_count() > 64 {
            return;
        }
        let near = |x: i64, around: &[i64]| around.iter().map(|d| x.saturating_add(*d)).collect::<Vec<_>>();
        let mut points: Vec<i64> = regions
            .iter()
            .flat_map(|&(s, f)| near(s, &[-1, 0, 1]).into_iter().chain(near(f, &[-1, 0, 1])))
            .chain(stop.into_iter().flat_map(|(s, f)| near(s, &[-1, 0]).into_iter().chain(near(f, &[-1, 0]))))
            .collect();
        points.extend(self.new.chain_ends().into_iter().flat_map(|e| near(e, &[-1, 0, 1])));
        points.extend([0, 1_000_000_007]);
        points.sort_unstable();
        points.dedup();
        for &p in &points {
            for (jb_name, jb) in [("on time", ON_TIME as fn(i64) -> i64), ("expired", EXPIRED)] {
                for horizon in [i64::MIN, p.saturating_add(1)] {
                    for len in [Some(1), Some(40), None] {
                        let receipt = Receipt { generated: len.and(Some(8)), now_k: 0 };
                        let (mut n, mut o) = (self.new.clone(), self.old.clone());
                        let (nv, ov) = (n.accept(p, len, 0, jb, horizon, receipt), o.accept(p, len, 0, jb, horizon, receipt));
                        self.agree(&format!("probe accept({p}, {len:?}) {jb_name} horizon {horizon} after `{call}`"), &ov, &nv);
                    }
                    let (n, o) = (self.new.region_move(p, Some(5), 0, jb, horizon), self.old.region_move(p, Some(5), 0, jb, horizon));
                    self.agree(&format!("probe region_move({p}) {jb_name} horizon {horizon} after `{call}`"), &o, &n);
                    let (n, o) = (self.new.first_free(p, true, 0, jb, horizon), self.old.first_free(p, true, 0, jb, horizon));
                    self.agree(&format!("probe first_free({p}) {jb_name} horizon {horizon} after `{call}`"), &o, &n);
                    let (n, o) = (self.new.place(p, Some(10), 0, jb, horizon), self.old.place(p, Some(10), 0, jb, horizon));
                    self.agree(&format!("probe place({p}) {jb_name} horizon {horizon} after `{call}`"), &o, &n);
                }
                let (n, o) = (self.new.continuation_open(p, 0, jb), self.old.continuation_open(p, 0, jb));
                self.agree(&format!("probe continuation_open({p}) {jb_name} after `{call}`"), &o, &n);
            }
            let (n, o) = (self.new.stageable(p), self.old.stageable(p));
            self.agree(&format!("probe stageable({p}) after `{call}`"), &o, &n);
            let (n, o) = (self.new.held_bytes(p), self.old.held_bytes(p));
            self.agree(&format!("probe held_bytes({p}) after `{call}`"), &o, &n);
        }
        self.agree("pieces", &self.old.piece_count(), &self.new.piece_count());
        self.agree("until", &self.old.until(), &self.new.until());
        self.agree("pending_switch", &self.old.pending_switch(), &self.new.pending_switch());
    }

    fn aimed_inside_an_ended_region(&self, sample: i64, call: &str) {
        if self.new.ended.iter().any(|e| e.start <= sample && sample < e.front) {
            log("structure_on_ended", call);
        }
    }

    pub fn limit(&mut self, bound: u64) {
        mutate!(self.limit(bound))
    }
    pub fn held_bytes(&self, now_k: i64) -> u64 {
        both!(self.held_bytes(now_k))
    }
    pub fn piece_count(&self) -> usize {
        both!(self.piece_count())
    }
    pub fn partial_pieces(&self, now_k: i64) -> usize {
        both!(self.partial_pieces(now_k))
    }
    #[allow(dead_code)]
    pub(super) fn clip_piece(&mut self, e: i64, stop: i64) {
        mutate!(self.clip_piece(e, stop))
    }
    pub fn restore_piece(&mut self, start: i64, len: Option<i64>, generated: Option<u64>) {
        mutate!(self.restore_piece(start, len, generated))
    }
    pub fn arm(&mut self, gap: i64) {
        mutate!(self.arm(gap))
    }
    pub fn book(&mut self, end: Option<i64>) {
        mutate!(self.book(end))
    }
    pub fn stop(&mut self, bound: i64) {
        mutate!(self.stop(bound))
    }
    pub fn stageable(&self, receipt: i64) -> Result<(), Refusal> {
        both!(self.stageable(receipt))
    }
    pub fn until(&self) -> Option<Until> {
        both!(self.until())
    }
    pub fn accept(&mut self, start: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64, receipt: Receipt) -> Result<(), Overlap> {
        mutate!(self.accept(start, len, now, &join_by, horizon, receipt))
    }
    pub fn continuation_open(&self, e: i64, now: i64, join_by: impl Fn(i64) -> i64) -> bool {
        both!(self.continuation_open(e, now, &join_by))
    }
    pub fn end_finite(&mut self, e: i64) {
        self.aimed_inside_an_ended_region(e - 1, "end_finite");
        mutate!(self.end_finite(e))
    }
    pub fn close(&mut self, e: i64) -> Option<i64> {
        mutate!(self.close(e))
    }
    pub fn first_free(&self, k: i64, joins: bool, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        both!(self.first_free(k, joins, now, &join_by, horizon))
    }
    pub fn place(&self, from: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        both!(self.place(from, len, now, &join_by, horizon))
    }
    pub fn place_untimed(&self, at: i64, ordinary: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        both!(self.place_untimed(at, ordinary, len, now, &join_by, horizon))
    }
    pub fn region_move(&self, at: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Result<i64, Overlap> {
        both!(self.region_move(at, len, now, &join_by, horizon))
    }
    pub fn move_untimed(&mut self, old: i64, from: i64, len: Option<i64>) -> Option<i64> {
        self.aimed_inside_an_ended_region(old, "move_untimed");
        mutate!(self.move_untimed(old, from, len))
    }
    pub fn prune(&mut self, now_k: i64) {
        mutate!(self.prune(now_k))
    }
    fn note_halt(&mut self, t: i64, stop: i64) {
        if let Some((last_t, last_stop)) = self.last_halt {
            if t < last_t {
                log("halt_t_decreases", "halt");
            }
            if stop < last_stop {
                log("halt_bound_decreases", "halt");
            }
        }
        self.last_halt = Some((t, stop));
    }
    pub fn halt(&mut self, t: i64, stop: i64) {
        self.note_halt(t, stop);
        mutate!(self.halt(t, stop))
    }
    pub fn halt_played(&mut self, t: i64, stop: i64, played: i64) {
        self.note_halt(t, stop);
        mutate!(self.halt_played(t, stop, played))
    }
    pub fn switch(&mut self, id: ActionId, boundary: i64, now_k: i64, started: bool, carried: Carried) -> Result<(), SwitchRefusal> {
        mutate!(self.switch(id, boundary, now_k, started, carried))
    }
    pub fn issued(&mut self, id: ActionId) {
        mutate!(self.issued(id))
    }
    pub fn carried(&mut self, id: ActionId, carried: Carried) {
        mutate!(self.carried(id, carried))
    }
    pub fn lose(&mut self, played: i64) {
        mutate!(self.lose(played))
    }
    pub fn move_switch(&mut self, id: ActionId, to: i64) {
        mutate!(self.move_switch(id, to))
    }
    pub fn pending_switch(&self) -> Option<ActionId> {
        both!(self.pending_switch())
    }
    pub fn settle_unresolved(&mut self) {
        mutate!(self.settle_unresolved())
    }
    pub fn cancel_switch(&mut self) -> bool {
        mutate!(self.cancel_switch())
    }
    pub fn abandon(&mut self, cursor_k: i64, now_k: i64, bound: i64) -> Vec<Settled> {
        if let Some((_, last_stop)) = self.last_halt {
            if close_front(cursor_k, CLOSE_SAMPLES, CLOSE_GAP) < last_stop {
                log("abandon_below_stop", "abandon");
            }
        }
        mutate!(self.abandon(cursor_k, now_k, bound))
    }
    pub fn advance(&mut self, now_k: i64) {
        mutate!(self.advance(now_k))
    }
    pub fn take_settled(&mut self) -> Vec<Settled> {
        mutate!(self.take_settled())
    }
    pub fn move_start(&mut self, old: i64, new: i64, len: Option<i64>) -> Result<(), Overlap> {
        self.aimed_inside_an_ended_region(old, "move_start");
        mutate!(self.move_start(old, new, len))
    }
    pub fn drop_piece(&mut self, start: i64, len: Option<i64>) {
        self.aimed_inside_an_ended_region(start, "drop_piece");
        mutate!(self.drop_piece(start, len))
    }
    #[doc(hidden)]
    pub fn check(&self) {
        self.new.check();
    }
    #[doc(hidden)]
    pub fn view(&self) -> Regions {
        self.new.view()
    }
    #[doc(hidden)]
    pub fn ended_view(&self) -> Vec<(i64, i64)> {
        self.new.ended_view()
    }
    /// Whether today's record is still compared (it stops at its first #147-class raise).
    pub fn compared(&self) -> bool {
        self.live
    }
}

#[cfg(test)]
mod tests {
    //! The shadow's own checks (neg. self-tests): what sets `under_halt`, and that no other difference is excused.
    use super::*;

    fn armed() -> Shadow {
        let mut s = Shadow::unarmed();
        s.arm(15);
        s.accept(0, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
        s
    }

    #[test]
    fn a_switch_a_halt_reached_that_settles_applied_stops_the_comparison_at_the_first_difference() {
        // A1: the Mock's second Stop below b. Today's record cancels the new chain into the Stop's region, the new one adds nothing: the difference is the named one.
        let mut s = armed();
        s.switch(ActionId(1), 100, 10, true, Carried::Sent).unwrap();
        s.halt_played(50, 150, 145);
        s.settle_unresolved();
        assert!(s.under_halt && s.compared());
        s.halt_played(50, 150, 145);
        assert!(!s.compared(), "logged as switch_under_halt");
    }

    #[test]
    #[should_panic(expected = "shadow:")]
    fn a_switch_a_halt_cancelled_excuses_nothing() {
        // The halt's bound is below b: the switch settles cancelled and `apply` never runs, so a later difference is a real one.
        let mut s = armed();
        s.switch(ActionId(1), 200, 10, true, Carried::Sent).unwrap();
        s.halt(50, 100);
        assert!(!s.under_halt);
        s.new.accept(500, Some(10), 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
        s.advance(1);
    }

    #[test]
    #[should_panic(expected = "shadow:")]
    fn a_switch_no_halt_reached_excuses_nothing_after_an_earlier_halt() {
        let mut s = Shadow::unarmed();
        s.arm(15);
        s.accept(0, Some(40), 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
        s.halt(10, 30);
        s.accept(50, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
        s.switch(ActionId(1), 100, 50, true, Carried::Sent).unwrap();
        s.advance(100);
        assert!(!s.under_halt);
        s.new.accept(30, Some(1), 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
        s.advance(101);
    }
}
