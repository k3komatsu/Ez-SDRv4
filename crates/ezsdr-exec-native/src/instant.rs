//! The one decision the Executor makes about time: whether an instant is not after another, exactly
//! (NX-11), and the one container that keeps instants in order (parameter timelines and timers).

use ezsdr_kernel::module_api::ModuleError;
use ezsdr_kernel::time::{ClockDomain, ClockDomainKind, ClockRegistry, TimeError, TimePoint};

fn refused(a: TimePoint, b: TimePoint, why: impl std::fmt::Display) -> ModuleError {
    ModuleError::rejected(format!("NX-11: instants in {} and {} cannot be ordered: {why}", a.domain(), b.domain()))
}

/// Whether `a` is at or before `b`, exactly, across the domains of one root: each instant is placed on the root as the fraction `(ticks * n + origin * d) / d` (TM-4) and the two fractions are
/// cross-multiplied in 128 bits, so no instant is converted into a tick range it may not fit (with TM-3's bounds the products need at most 127 bits). Two roots (or an unknown domain) fail the call (NX-11).
pub(crate) fn not_after(registry: &ClockRegistry, a: TimePoint, b: TimePoint) -> Result<bool, ModuleError> {
    if a.domain() == b.domain() {
        return Ok(a.try_cmp(b).map_err(|e| refused(a, b, e))?.is_le());
    }
    let (da, db) = (registry.get(a.domain()).map_err(|e| refused(a, b, e))?, registry.get(b.domain()).map_err(|e| refused(a, b, e))?);
    if da.root_id() != db.root_id() {
        return Err(refused(a, b, TimeError::Unrelated { a: a.domain(), b: b.domain() }));
    }
    let terms = |d: &ClockDomain| match &d.kind {
        ClockDomainKind::Root { .. } => (1i128, 1i128, 0i128),
        ClockDomainKind::Derived { root_ticks_per_tick, origin, .. } => (root_ticks_per_tick.num() as i128, root_ticks_per_tick.den() as i128, *origin as i128),
    };
    let ((na, den_a, oa), (nb, den_b, ob)) = (terms(&da), terms(&db));
    let place = |ticks: i64, n: i128, d: i128, o: i128, other: i128| (ticks as i128).checked_mul(n).and_then(|v| v.checked_add(o.checked_mul(d)?)).and_then(|v| v.checked_mul(other));
    match (place(a.ticks_in(da.id).expect("a's own domain"), na, den_a, oa, den_b), place(b.ticks_in(db.id).expect("b's own domain"), nb, den_b, ob, den_a)) {
        (Some(lhs), Some(rhs)) => Ok(lhs <= rhs),
        _ => Err(refused(a, b, TimeError::Overflow)),
    }
}

/// A stable sorted list: an entry goes after every entry not after it, so equal instants keep their
/// arrival order (UC-2).
pub(crate) struct Ordered<T>(Vec<(TimePoint, T)>);

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Ordered(Vec::new())
    }
}

impl<T> Ordered<T> {
    pub(crate) fn insert(&mut self, registry: &ClockRegistry, at: TimePoint, value: T) -> Result<(), ModuleError> {
        let mut position = self.0.len();
        while position > 0 && !not_after(registry, self.0[position - 1].0, at)? {
            position -= 1;
        }
        self.0.insert(position, (at, value));
        Ok(())
    }

    /// The last entry at or before `t`, the one in effect at `t`.
    pub(crate) fn last_not_after(&self, registry: &ClockRegistry, t: TimePoint) -> Result<Option<&T>, ModuleError> {
        for (at, value) in self.0.iter().rev() {
            if not_after(registry, *at, t)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// Removes and returns every entry, in order.
    pub(crate) fn drain(&mut self) -> Vec<(TimePoint, T)> {
        std::mem::take(&mut self.0)
    }

    /// Removes and returns every entry at or before `t`, in order.
    pub(crate) fn take_due(&mut self, registry: &ClockRegistry, t: TimePoint) -> Result<Vec<(TimePoint, T)>, ModuleError> {
        let mut due = 0;
        while due < self.0.len() && not_after(registry, self.0[due].0, t)? {
            due += 1;
        }
        Ok(self.0.drain(..due).collect())
    }
}

#[cfg(test)]
mod tests {
    use ezsdr_kernel::id::ClockDomainId;
    use ezsdr_kernel::time::{ClockDomain, EpochRef, Rational};

    use super::*;

    const ROOT: ClockDomainId = ClockDomainId::local(7);
    const SAMPLES: ClockDomainId = ClockDomainId::local(8);
    const SHIFTED: ClockDomainId = ClockDomainId::local(9);
    const THIRDS: ClockDomainId = ClockDomainId::local(10);
    const ROOT2: ClockDomainId = ClockDomainId::local(11);

    fn registry() -> ClockRegistry {
        let r = ClockRegistry::new();
        let epoch = || EpochRef::Arbitrary { set_by: "test".to_owned() };
        r.register(ClockDomain::root(ROOT, Rational::new(1_000_000_000, 1).unwrap(), epoch())).unwrap();
        r.register(ClockDomain::root(ROOT2, Rational::new(1_000_000_000, 1).unwrap(), epoch())).unwrap();
        r.register(ClockDomain::derived(SAMPLES, ROOT, Rational::new(1_000, 1).unwrap(), 0)).unwrap();
        r.register(ClockDomain::derived(SHIFTED, ROOT, Rational::new(1_000, 1).unwrap(), 5)).unwrap();
        r.register(ClockDomain::derived(THIRDS, ROOT, Rational::new(1_000, 3).unwrap(), 0)).unwrap();
        r
    }

    fn p(domain: ClockDomainId, ticks: i64) -> TimePoint {
        TimePoint::new(domain, ticks)
    }

    #[test]
    fn instant_not_after_table() {
        // Rule: NX-11.
        let r = registry();
        let na = |a, b| not_after(&r, a, b).unwrap();
        assert!(na(p(ROOT, 5), p(ROOT, 5)) && !na(p(ROOT, 5), p(ROOT, 4)) && na(p(ROOT, 4), p(ROOT, 5)));
        // Equal across domains: both ways.
        assert!(na(p(ROOT, 3000), p(SAMPLES, 3)) && na(p(SAMPLES, 3), p(ROOT, 3000)));
        assert!(!na(p(ROOT, 3000), p(SAMPLES, 2)));
        // 3500 ns is between sample 3 and sample 4: after 3, before 4.
        assert!(!na(p(ROOT, 3500), p(SAMPLES, 3)) && na(p(ROOT, 3500), p(SAMPLES, 4)));
        // THIRDS tick 1 is 333.33 ns.
        assert!(!na(p(THIRDS, 1), p(ROOT, 333)) && na(p(THIRDS, 1), p(ROOT, 334)));
        assert!(na(p(ROOT, 333), p(THIRDS, 1)) && !na(p(ROOT, 334), p(THIRDS, 1)));
        // SHIFTED tick 0 is ROOT 5.
        assert!(na(p(SHIFTED, 0), p(ROOT, 5)) && !na(p(SHIFTED, 0), p(ROOT, 4)) && na(p(ROOT, 5), p(SHIFTED, 0)));
        // Two roots, an unknown domain.
        let e = not_after(&r, p(ROOT, 1), p(ROOT2, 1)).unwrap_err();
        assert!(e.message.starts_with("NX-11:") && e.message.contains(&ROOT2.to_string()), "{}", e.message);
        assert!(not_after(&r, p(ROOT, 1), p(ClockDomainId::local(99), 1)).is_err());
    }

    #[test]
    fn instant_order_does_not_narrow_to_either_domains_tick_range() {
        // Rule: NX-11. A domain ticking 2^30 times per root tick holds fewer than 9e9 root ticks in an `i64`: the root instant 10^10 is out of its range, but plainly after the domain's tick 0.
        let r = registry();
        let fine = ClockDomainId::local(12);
        r.register(ClockDomain::derived(fine, ROOT, Rational::new(1, 1 << 30).unwrap(), 0)).unwrap();
        let na = |a, b| not_after(&r, a, b).unwrap();
        assert!(!na(p(ROOT, 10_000_000_000), p(fine, 0)) && na(p(fine, 0), p(ROOT, 10_000_000_000)));
        assert!(na(p(ROOT, -10_000_000_000), p(fine, 0)) && !na(p(fine, 0), p(ROOT, -10_000_000_000)));
        // Inside the range nothing changes.
        assert!(na(p(ROOT, 3), p(fine, 3 << 30)) && !na(p(ROOT, 4), p(fine, 3 << 30)));
        // Two unit-ratio domains with origins 10 and -10: converting either into the other leaves `i64` at the extremes, yet the order is plain (root instants i64::MAX + 10 and i64::MIN - 10).
        let (late, early) = (ClockDomainId::local(13), ClockDomainId::local(14));
        r.register(ClockDomain::derived(late, ROOT, Rational::new(1, 1).unwrap(), 10)).unwrap();
        r.register(ClockDomain::derived(early, ROOT, Rational::new(1, 1).unwrap(), -10)).unwrap();
        assert!(na(p(early, i64::MIN), p(late, i64::MAX)) && !na(p(late, i64::MAX), p(early, i64::MIN)));
        assert!(na(p(late, i64::MAX), p(late, i64::MAX)) && na(p(late, 0), p(early, 20)) && !na(p(late, 0), p(early, 19)));
    }

    fn order(list: &Ordered<char>) -> String {
        list.0.iter().map(|(_, c)| *c).collect()
    }

    #[test]
    fn ordered_insert_is_stable_at_one_instant_and_sorts_across_instants() {
        let r = registry();
        let mut list = Ordered::default();
        for (t, c) in [(10, 'a'), (5, 'b'), (10, 'c'), (7, 'd'), (10, 'e')] {
            list.insert(&r, p(ROOT, t), c).unwrap();
        }
        assert_eq!(order(&list), "bdace");
        // Mixed domains sort exactly: SAMPLES 7 is ROOT 7000, after ROOT 6999 and before ROOT 7001.
        let mut mixed = Ordered::default();
        for (t, c) in [(p(ROOT, 7001), 'x'), (p(SAMPLES, 7), 'y'), (p(ROOT, 6999), 'z'), (p(ROOT, 7000), 'w')] {
            mixed.insert(&r, t, c).unwrap();
        }
        assert_eq!(order(&mixed), "zywx");
    }

    #[test]
    fn ordered_last_not_after_and_take_due() {
        let r = registry();
        let mut list = Ordered::default();
        for (t, c) in [(10, 'a'), (5, 'b'), (10, 'c'), (7, 'd'), (10, 'e')] {
            list.insert(&r, p(ROOT, t), c).unwrap();
        }
        assert_eq!(list.last_not_after(&r, p(ROOT, 10)).unwrap(), Some(&'e'));
        assert_eq!(list.last_not_after(&r, p(ROOT, 9)).unwrap(), Some(&'d'));
        assert_eq!(list.last_not_after(&r, p(ROOT, 4)).unwrap(), None);
        let taken: String = list.take_due(&r, p(ROOT, 7)).unwrap().into_iter().map(|(_, c)| c).collect();
        assert_eq!(taken, "bd");
        assert_eq!(order(&list), "ace");
        let rest: String = list.take_due(&r, p(ROOT, 10)).unwrap().into_iter().map(|(_, c)| c).collect();
        assert_eq!(rest, "ace");
        assert!(list.0.is_empty());
    }
}
