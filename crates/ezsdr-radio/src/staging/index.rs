//! The booking record's index (#146): an augmented treap keyed by region start, holding the chains and the ended regions, with the walk that answers `first_free` and `place`.
//!
//! Every answer is the one the scans of #147 A gave: the model test checks the index against a sorted `Vec`.
//!
//! **I1:** no key lies inside a chain's payload `[start, end)`. **J4:** a chain with `join` holds no key in `(start, front)`. Both are kept by the record and asserted by [`Index::check`].

use std::hash::{BuildHasher, Hasher};

use super::{Chain, Ended};
use crate::segment::{CLOSE_GAP, predicted_front};
use crate::x3xx::PACKETS;

#[cfg(test)]
mod tests;

/// What an entry holds: a chain or an ended region.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Region {
    Chain(Chain),
    Ended(Ended),
}

impl Region {
    pub(super) fn start(&self) -> i64 {
        match self {
            Region::Chain(c) => c.start,
            Region::Ended(e) => e.start,
        }
    }

    pub(super) fn front(&self) -> i64 {
        match self {
            Region::Chain(c) => c.front,
            Region::Ended(e) => e.front,
        }
    }

    /// The end of a finite chain with `join`: the sample a booking may continue it at.
    fn join_end(&self) -> Option<i64> {
        match self {
            Region::Chain(c) if c.join && c.end < i64::MAX => Some(c.end),
            _ => None,
        }
    }

    pub(super) fn is_chain(&self) -> bool {
        matches!(self, Region::Chain(_))
    }

    fn ended_front(&self) -> Option<i64> {
        match self {
            Region::Ended(e) => Some(e.front),
            Region::Chain(_) => None,
        }
    }
}

/// A region and its arrival number: the order the record lists its chains and its ended regions in.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Entry {
    pub(super) seq: u64,
    pub(super) region: Region,
}

/// What a subtree knows of itself, pulled from its children.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Agg {
    /// The largest front.
    max_front: i64,
    /// The largest end of a finite chain with `join`; `None` if there is none.
    max_join_end: Option<i64>,
    /// The leftmost key.
    first_key: i64,
    /// The rightmost entry's front.
    last_front: i64,
    /// Every consecutive pair has `front == next key`.
    adj: bool,
    /// The subtree holds a chain.
    has_chain: bool,
    /// The largest front of an ended region.
    max_ended_front: Option<i64>,
}

/// The walk's bound on keys folded one by one (32; a test sets it).
fn steps() -> usize {
    #[cfg(test)]
    return super::visits::steps().max(1);
    #[cfg(not(test))]
    32
}

#[derive(Clone)]
struct Node {
    entry: Entry,
    prio: u64,
    l: Link,
    r: Link,
    a: Agg,
}

type Link = Option<Box<Node>>;

impl Node {
    fn key(&self) -> i64 {
        self.entry.region.start()
    }
}

/// The one accessor the queries read nodes through: every read is counted.
fn rd(link: &Link) -> Option<&Node> {
    let n = link.as_deref();
    if n.is_some() {
        visit!(nodes, 1);
    }
    n
}

fn agg_of(n: &Node) -> Agg {
    let (key, front) = (n.key(), n.entry.region.front());
    let mut a = Agg {
        max_front: front,
        max_join_end: n.entry.region.join_end(),
        first_key: key,
        last_front: front,
        adj: true,
        has_chain: n.entry.region.is_chain(),
        max_ended_front: n.entry.region.ended_front(),
    };
    if let Some(l) = n.l.as_deref().map(|c| c.a) {
        a.max_front = a.max_front.max(l.max_front);
        a.max_join_end = a.max_join_end.max(l.max_join_end);
        a.first_key = l.first_key;
        a.adj &= l.adj && l.last_front == key;
        a.has_chain |= l.has_chain;
        a.max_ended_front = a.max_ended_front.max(l.max_ended_front);
    }
    if let Some(r) = n.r.as_deref().map(|c| c.a) {
        a.max_front = a.max_front.max(r.max_front);
        a.max_join_end = a.max_join_end.max(r.max_join_end);
        a.last_front = r.last_front;
        a.adj &= r.adj && front == r.first_key;
        a.has_chain |= r.has_chain;
        a.max_ended_front = a.max_ended_front.max(r.max_ended_front);
    }
    a
}

fn pull(n: &mut Node) {
    n.a = agg_of(n);
}

/// Joins two trees, every key of `a` below every key of `b`; the larger priority is the root.
fn merge(a: Link, b: Link) -> Link {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(mut x), Some(mut y)) => {
            visit!(nodes, 1);
            if x.prio >= y.prio {
                x.r = merge(x.r.take(), Some(y));
                pull(&mut x);
                Some(x)
            } else {
                y.l = merge(Some(x), y.l.take());
                pull(&mut y);
                Some(y)
            }
        }
    }
}

/// Splits by a predicate that is true for small keys: the keys it holds for, and the rest.
fn split(link: Link, left: &dyn Fn(i64) -> bool) -> (Link, Link) {
    match link {
        None => (None, None),
        Some(mut n) => {
            visit!(nodes, 1);
            if left(n.key()) {
                let (a, b) = split(n.r.take(), left);
                n.r = a;
                pull(&mut n);
                (Some(n), b)
            } else {
                let (a, b) = split(n.l.take(), left);
                n.l = b;
                pull(&mut n);
                (a, Some(n))
            }
        }
    }
}

/// Reads one aggregate over the range `(lo, hi)` of keys, both exclusive and `None` for unbounded, leaving out the key `skip`: whole subtrees by their aggregate, the rest by descent.
fn range_fold(link: &Link, ub: Option<i64>, lo: Option<i64>, hi: Option<i64>, skip: Option<i64>, agg: fn(&Agg) -> Option<i64>, own: fn(&Region) -> Option<i64>) -> Option<i64> {
    let n = rd(link)?;
    let key = n.key();
    let inside_lo = lo.is_none_or(|l| n.a.first_key > l);
    let inside_hi = hi.is_none_or(|h| ub.is_some_and(|u| u <= h));
    let may_skip = skip.is_some_and(|s| s >= n.a.first_key && ub.is_none_or(|u| s < u));
    if inside_lo && inside_hi && !may_skip {
        return agg(&n.a);
    }
    let mut best = None;
    if !lo.is_some_and(|l| key <= l) {
        best = best.max(range_fold(&n.l, Some(key), lo, hi, skip, agg, own));
    }
    if lo.is_none_or(|l| key > l) && hi.is_none_or(|h| key < h) && skip != Some(key) {
        best = best.max(own(&n.entry.region));
    }
    if !hi.is_some_and(|h| key.saturating_add(1) >= h) {
        best = best.max(range_fold(&n.r, ub, lo, hi, skip, agg, own));
    }
    best
}

/// The stretch scan of [`Index::stretch_end`]: members in `[s0, cap)` in key order, `prev` the front of the last one seen. True once a member's front is not the next key (or the range ends). `cut` is set where the cap stops the scan at the member's adjacent key.
fn stretch_scan(link: &Link, lb: Option<i64>, ub: Option<i64>, s0: i64, cap: i64, prev: &mut Option<i64>, cut: &mut bool) -> bool {
    let Some(n) = rd(link) else { return false };
    let key = n.key();
    if ub.is_some_and(|u| u <= s0) {
        return false;
    }
    if lb.is_some_and(|l| l.saturating_add(1) >= cap) {
        *cut |= *prev == Some(n.a.first_key);
        return true;
    }
    let inside = n.a.first_key >= s0 && (cap == i64::MAX || ub.is_some_and(|u| u <= cap));
    if inside && n.a.adj && prev.is_none_or(|p| p == n.a.first_key) {
        *prev = Some(n.a.last_front);
        return false;
    }
    if stretch_scan(&n.l, lb, Some(key), s0, cap, prev, cut) {
        return true;
    }
    if key >= cap {
        *cut |= *prev == Some(key);
        return true;
    }
    if key >= s0 {
        if prev.is_some_and(|p| p != key) {
            return true;
        }
        *prev = Some(n.entry.region.front());
    }
    stretch_scan(&n.r, Some(key), ub, s0, cap, prev, cut)
}

/// How the next priority is drawn: from the record's stream, or, in tests, constant or rising.
#[cfg(test)]
#[derive(Clone, Copy)]
enum Prio {
    Stream,
    Constant(u64),
    Rising,
}

#[derive(Clone)]
pub(super) struct Index {
    root: Link,
    seq: u64,
    rng: u64,
    #[cfg(test)]
    prio: Prio,
}

impl Index {
    /// An empty index with its own priority stream, seeded from the process's random state: users choose starts but never see priorities.
    pub(super) fn new() -> Index {
        let seed = std::collections::hash_map::RandomState::new().build_hasher().finish();
        Index {
            root: None,
            seq: 0,
            rng: seed,
            #[cfg(test)]
            prio: Prio::Stream,
        }
    }

    /// Test-only: replaces the seed of an empty index (the stream is production's), so visit counts are reproducible.
    #[cfg(test)]
    pub(super) fn reseed(&mut self, seed: u64) {
        assert!(self.root.is_none());
        self.rng = seed;
    }

    /// Test-only: the priority stream's seed, read before any draw (for replaying an unseeded run with `reseed`).
    #[cfg(test)]
    pub(super) fn seed(&self) -> u64 {
        assert!(self.root.is_none(), "the seed is read before any draw");
        self.rng
    }

    /// splitmix64.
    fn draw(&mut self) -> u64 {
        #[cfg(test)]
        match self.prio {
            Prio::Constant(c) => return c,
            Prio::Rising => {
                self.rng = self.rng.wrapping_add(1);
                return self.rng;
            }
            Prio::Stream => {}
        }
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next arrival number.
    pub(super) fn fresh_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    // ---- mutations ----

    /// Adds a region at its start, which no entry holds, under `seq`.
    pub(super) fn insert(&mut self, seq: u64, region: Region) {
        let prio = self.draw();
        self.insert_with(prio, seq, region);
    }

    fn insert_with(&mut self, prio: u64, seq: u64, region: Region) {
        let key = region.start();
        let node = Box::new(Node {
            a: Agg { max_front: 0, max_join_end: None, first_key: key, last_front: 0, adj: true, has_chain: false, max_ended_front: None },
            entry: Entry { seq, region },
            prio,
            l: None,
            r: None,
        });
        let mut node = node;
        pull(&mut node);
        let (l, r) = split(self.root.take(), &|k| k < key);
        debug_assert!(r.as_deref().is_none_or(|n| n.a.first_key > key), "a start is held twice");
        self.root = merge(merge(l, Some(node)), r);
        self.seq = self.seq.max(seq);
        debug_assert!(self.i1_holds_around(key), "I1: an entry lies inside a chain's payload");
    }

    /// Takes the entry at `key` out.
    pub(super) fn remove(&mut self, key: i64) -> Option<Entry> {
        let (l, rest) = split(self.root.take(), &|k| k < key);
        let (m, r) = split(rest, &|k| k <= key);
        self.root = merge(l, r);
        m.map(|n| n.entry)
    }

    /// Changes the entry at `key` in place and pulls the path back up. The start does not change (that is a remove and an insert under the same `seq`).
    pub(super) fn update<R>(&mut self, key: i64, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        fn go<R>(link: &mut Link, key: i64, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
            let n = link.as_deref_mut()?;
            visit!(nodes, 1);
            let out = match key.cmp(&n.key()) {
                std::cmp::Ordering::Equal => {
                    let out = f(&mut n.entry);
                    assert_eq!(n.key(), key, "an update never moves a start");
                    Some(out)
                }
                std::cmp::Ordering::Less => go(&mut n.l, key, f),
                std::cmp::Ordering::Greater => go(&mut n.r, key, f),
            };
            pull(n);
            out
        }
        let out = go(&mut self.root, key, f);
        if out.is_some() {
            debug_assert!(self.i1_holds_around(key), "I1: a chain reaches past a later key");
        }
        out
    }

    /// Splits off the entries with keys at or above `key`.
    pub(super) fn split_off(&mut self, key: i64) -> Index {
        let (l, r) = split(self.root.take(), &|k| k < key);
        self.root = l;
        let rng = self.draw();
        Index {
            root: r,
            seq: self.seq,
            rng,
            #[cfg(test)]
            prio: self.prio_mode(),
        }
    }

    /// Joins `other` back on: every key of `other` is above every key here.
    pub(super) fn append(&mut self, mut other: Index) {
        debug_assert!(self.raw_where(|_| true, true).zip(other.raw_where(|_| true, false)).is_none_or(|(l, r)| l.key() < r.key()), "append: the left part ends below the right part's first key");
        self.seq = self.seq.max(other.seq);
        self.root = merge(self.root.take(), other.root.take());
    }

    #[cfg(test)]
    fn prio_mode(&self) -> Prio {
        self.prio
    }

    // ---- lookups ----

    /// The last node whose key satisfies `f`, which holds for small keys.
    fn last_where(&self, f: impl Fn(i64) -> bool) -> Option<&Node> {
        let (mut link, mut best) = (&self.root, None);
        while let Some(n) = rd(link) {
            if f(n.key()) {
                best = Some(n);
                link = &n.r;
            } else {
                link = &n.l;
            }
        }
        best
    }

    /// The first node whose key satisfies `f`, which holds for large keys.
    fn first_where(&self, f: impl Fn(i64) -> bool) -> Option<&Node> {
        let (mut link, mut best) = (&self.root, None);
        while let Some(n) = rd(link) {
            if f(n.key()) {
                best = Some(n);
                link = &n.l;
            } else {
                link = &n.r;
            }
        }
        best
    }

    /// The entry with the largest key below `x`.
    pub(super) fn pred(&self, x: i64) -> Option<&Entry> {
        self.last_where(|k| k < x).map(|n| &n.entry)
    }

    /// The entry with the largest key at or below `x`.
    fn floor(&self, x: i64) -> Option<&Entry> {
        self.last_where(|k| k <= x).map(|n| &n.entry)
    }

    /// The entry with the smallest key above `x`.
    pub(super) fn succ(&self, x: i64) -> Option<&Entry> {
        self.first_where(|k| k > x).map(|n| &n.entry)
    }

    pub(super) fn get(&self, key: i64) -> Option<&Entry> {
        self.floor(key).filter(|e| e.region.start() == key)
    }

    /// The rightmost entry (the repeat, when there is one).
    pub(super) fn rightmost(&self) -> Option<&Entry> {
        self.last_where(|_| true).map(|n| &n.entry)
    }

    /// The leftmost entry.
    pub(super) fn first(&self) -> Option<&Entry> {
        self.first_where(|_| true).map(|n| &n.entry)
    }

    /// The keys of the ended regions with a front above `x`, found through `max_ended_front`: no subtree without one is entered.
    pub(super) fn ended_above(&self, x: i64) -> Vec<i64> {
        fn go(link: &Link, x: i64, out: &mut Vec<i64>) {
            let Some(n) = rd(link) else { return };
            if n.a.max_ended_front.is_none_or(|f| f <= x) {
                return;
            }
            go(&n.l, x, out);
            if n.entry.region.ended_front().is_some_and(|f| f > x) {
                out.push(n.key());
            }
            go(&n.r, x, out);
        }
        let mut out = Vec::new();
        go(&self.root, x, &mut out);
        out
    }

    /// The largest front over the keys in `(lo, hi)`, leaving out the key `skip`.
    pub(super) fn max_front(&self, lo: Option<i64>, hi: Option<i64>, skip: Option<i64>) -> Option<i64> {
        range_fold(&self.root, None, lo, hi, skip, |a| Some(a.max_front), |r| Some(r.front()))
    }

    /// The largest front of an ended region over the keys at or below `upto`.
    pub(super) fn max_ended_front(&self, upto: i64) -> Option<i64> {
        let hi = upto.checked_add(1);
        range_fold(&self.root, None, None, hi, None, |a| a.max_ended_front, Region::ended_front)
    }

    /// The keys of the chains in `(lo, hi)`, found through `has_chain`: no subtree without one is entered.
    pub(super) fn chain_keys(&self, lo: Option<i64>, hi: Option<i64>) -> Vec<i64> {
        fn go(link: &Link, lo: Option<i64>, hi: Option<i64>, out: &mut Vec<i64>) {
            let Some(n) = rd(link) else { return };
            if !n.a.has_chain {
                return;
            }
            let key = n.key();
            if !lo.is_some_and(|l| key <= l) {
                go(&n.l, lo, hi, out);
            }
            if lo.is_none_or(|l| key > l) && hi.is_none_or(|h| key < h) && n.entry.region.is_chain() {
                out.push(key);
            }
            if !hi.is_some_and(|h| key.saturating_add(1) >= h) {
                go(&n.r, lo, hi, out);
            }
        }
        let mut out = Vec::new();
        go(&self.root, lo, hi, &mut out);
        out
    }

    /// J: the smallest end of a finite chain with `join` keyed below `b` (`None`: all keys) that is open. `open` holds from some end on: closed below, open above (a deadline that rises with the end).
    pub(super) fn first_open_join(&self, b: Option<i64>, open: &dyn Fn(i64) -> bool) -> Option<i64> {
        let mut link = &self.root;
        while let Some(n) = rd(link) {
            if b.is_some_and(|b| n.key() >= b) {
                link = &n.l;
                continue;
            }
            if rd(&n.l).and_then(|l| l.a.max_join_end).is_some_and(open) {
                link = &n.l;
                continue;
            }
            if n.entry.region.join_end().is_some_and(open) {
                return n.entry.region.join_end();
            }
            link = &n.r;
        }
        None
    }

    /// The front of the last member of the stretch that starts at the entry `s0`, keyed below `cap`: members are consecutive entries with `front == next key`.
    #[cfg(test)]
    fn stretch_end(&self, s0: i64, cap: i64) -> i64 {
        self.stretch_end_cut(s0, cap).0
    }

    /// [`Index::stretch_end`] and whether the cap cut the stretch (it went on at an adjacent key at or past `cap`).
    fn stretch_end_cut(&self, s0: i64, cap: i64) -> (i64, bool) {
        let (mut prev, mut cut) = (None, false);
        stretch_scan(&self.root, None, None, s0, cap, &mut prev, &mut cut);
        (prev.expect("the stretch starts at an entry below the cap"), cut)
    }

    // ---- views and checks ----

    fn nodes_in_order(&self) -> Vec<&Node> {
        let (mut out, mut stack, mut link) = (Vec::new(), Vec::new(), self.root.as_deref());
        while link.is_some() || !stack.is_empty() {
            while let Some(n) = link {
                stack.push(n);
                link = n.l.as_deref();
            }
            let n = stack.pop().unwrap();
            out.push(n);
            link = n.r.as_deref();
        }
        out
    }

    /// Every entry, in key order. O(n); tests and the views read it.
    pub(super) fn entries(&self) -> Vec<&Entry> {
        let all = self.nodes_in_order();
        visit!(nodes, all.len() as u64);
        all.into_iter().map(|n| &n.entry).collect()
    }

    /// The chains in arrival order.
    pub(super) fn chains(&self) -> Vec<&Chain> {
        let mut v: Vec<(u64, &Chain)> = self.entries().into_iter().filter_map(|e| if let Region::Chain(c) = &e.region { Some((e.seq, c)) } else { None }).collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    /// The ended regions in arrival order.
    pub(super) fn ended(&self) -> Vec<&Ended> {
        let mut v: Vec<(u64, &Ended)> = self.entries().into_iter().filter_map(|e| if let Region::Ended(x) = &e.region { Some((e.seq, x)) } else { None }).collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    /// I1 at the entry `key`: the next key is not inside its payload, and the previous chain's payload does not reach it.
    fn i1_holds_around(&self, key: i64) -> bool {
        let at = self.raw_where(|k| k <= key, true).filter(|n| n.key() == key);
        let after = at.is_none_or(|n| match &n.entry.region {
            Region::Chain(c) => self.raw_where(|k| k > key, false).is_none_or(|n| n.key() >= c.end),
            Region::Ended(_) => true,
        });
        let before = match self.raw_where(|k| k < key, true).map(|n| &n.entry.region) {
            Some(Region::Chain(c)) => c.end <= key,
            _ => true,
        };
        after && before
    }

    /// The last (`last`) or first node whose key satisfies `f`, read without a count: the assertions must not move `Visits::nodes`.
    fn raw_where(&self, f: impl Fn(i64) -> bool, last: bool) -> Option<&Node> {
        let (mut link, mut best) = (self.root.as_deref(), None);
        while let Some(n) = link {
            let hit = f(n.key());
            if hit {
                best = Some(n);
            }
            link = if hit == last { n.r.as_deref() } else { n.l.as_deref() };
        }
        best
    }

    /// Asserts every invariant: search and heap order, the aggregates recomputed, unique arrival numbers, I1 and J4. Tests only.
    pub(super) fn check(&self) {
        fn go(n: &Node) -> usize {
            let mut size = 1;
            for c in [n.l.as_deref(), n.r.as_deref()].into_iter().flatten() {
                assert!(c.prio <= n.prio, "heap order broken at key {}", n.key());
                size += go(c);
            }
            assert_eq!(n.a, agg_of(n), "stale aggregate at key {}", n.key());
            size
        }
        if let Some(r) = self.root.as_deref() {
            go(r);
        }
        let nodes = self.nodes_in_order();
        assert!(nodes.windows(2).all(|w| w[0].key() < w[1].key()), "keys are not strictly increasing");
        let mut seqs: Vec<u64> = nodes.iter().map(|n| n.entry.seq).collect();
        seqs.sort_unstable();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "an arrival number is held twice");
        for w in nodes.windows(2) {
            if let Region::Chain(c) = &w[0].entry.region {
                assert!(w[1].key() >= c.end, "I1: key {} lies inside the payload of the chain at {}", w[1].key(), c.start);
                assert!(!c.join || w[1].key() >= c.front, "J4: key {} lies inside the footprint of the join chain at {}", w[1].key(), c.start);
            }
        }
        for n in &nodes {
            if let Region::Chain(c) = &n.entry.region {
                assert!(!c.join || c.front >= c.end.saturating_add(CLOSE_GAP), "a join chain's front is past its end by the close gap: {c:?}");
            }
        }
    }

    /// The deepest node's depth (a root alone is 1). Tests only.
    #[cfg(test)]
    fn depth(&self) -> usize {
        fn go(l: &Link) -> usize {
            l.as_deref().map_or(0, |n| 1 + go(&n.l).max(go(&n.r)))
        }
        go(&self.root)
    }

    /// The aggregate at `key`. Tests only.
    #[cfg(test)]
    fn agg_at(&self, key: i64) -> Agg {
        let mut link = &self.root;
        while let Some(n) = link.as_deref() {
            match key.cmp(&n.key()) {
                std::cmp::Ordering::Equal => return n.a,
                std::cmp::Ordering::Less => link = &n.l,
                std::cmp::Ordering::Greater => link = &n.r,
            }
        }
        panic!("no entry at {key}")
    }

    /// The priority at `key`. Tests only.
    #[cfg(test)]
    fn prio_at(&self, key: i64) -> u64 {
        let mut link = &self.root;
        while let Some(n) = link.as_deref() {
            match key.cmp(&n.key()) {
                std::cmp::Ordering::Equal => return n.prio,
                std::cmp::Ordering::Less => link = &n.l,
                std::cmp::Ordering::Greater => link = &n.r,
            }
        }
        panic!("no entry at {key}")
    }
}

impl Drop for Index {
    /// Iterative, so that a deep tree never overflows the stack.
    fn drop(&mut self) {
        let mut stack = vec![self.root.take()];
        while let Some(link) = stack.pop() {
            if let Some(mut n) = link {
                stack.push(n.l.take());
                stack.push(n.r.take());
            }
        }
    }
}

/// Equality by rank: the chains and the ended regions, each in arrival order. Raw arrival numbers, priorities and shape do not count.
impl PartialEq for Index {
    fn eq(&self, other: &Index) -> bool {
        self.chains() == other.chains() && self.ended() == other.ended()
    }
}

impl Eq for Index {}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index").field("chains", &self.chains()).field("ended", &self.ended()).finish()
    }
}

// ---- the walk ----

/// What a call of `first_free` or `place` is asked, apart from the index: the Stop's region, whether the booking can join, the receipt instant and its deadline function, the hand-over horizon, the gap.
pub(super) struct Query<'q> {
    pub(super) stop: Option<(i64, i64)>,
    pub(super) joins: bool,
    pub(super) now: i64,
    pub(super) join_by: &'q dyn Fn(i64) -> i64,
    pub(super) horizon: i64,
    pub(super) gap: Option<i64>,
}

impl Query<'_> {
    fn open(&self, e: i64) -> bool {
        self.now <= (self.join_by)(e)
    }

    fn stop_holds(&self, k: i64) -> Option<i64> {
        self.stop.filter(|&(s, f)| s <= k && k < f).map(|(_, f)| f)
    }
}

/// An entry the walk has folded: its key, its front, and the end it may be joined at.
#[derive(Clone, Copy)]
struct Fold {
    key: i64,
    front: i64,
    join_end: Option<i64>,
}

/// A cursor for one call: an in-order stack over the keys not yet folded, the largest front of the folded keys but the last, and the last. (One slot is enough: J4 keeps a join chain's end from
/// being a key, so the newest folded entry below `k` is the only candidate for c*.)
struct Walk<'a> {
    idx: &'a Index,
    q: &'a Query<'a>,
    stack: Vec<&'a Node>,
    rest: Option<i64>,
    w: Option<Fold>,
    pos: Option<i64>,
}

impl<'a> Walk<'a> {
    fn new(idx: &'a Index, q: &'a Query<'a>) -> Walk<'a> {
        let mut w = Walk { idx, q, stack: Vec::new(), rest: None, w: None, pos: None };
        w.push_left(&idx.root);
        w
    }

    fn push_left(&mut self, mut link: &'a Link) {
        while let Some(n) = rd(link) {
            self.stack.push(n);
            link = &n.l;
        }
    }

    fn peek_key(&self) -> Option<i64> {
        self.stack.last().map(|n| n.key())
    }

    fn push_fold(&mut self, f: Fold) {
        if let Some(old) = self.w {
            self.rest = self.rest.max(Some(old.front));
        }
        self.w = Some(f);
        self.pos = Some(f.key);
    }

    fn fold_of(n: &Node) -> Fold {
        Fold { key: n.key(), front: n.entry.region.front(), join_end: n.entry.region.join_end() }
    }

    /// Folds the keys up to `x`, at most `STEPS` of them one by one, then the rest at once (a seek). Returns the largest front it folded. `overlap` counts the steps apart.
    fn advance(&mut self, x: i64, overlap: bool) -> Option<i64> {
        let (mut got, mut n) = (None, 0usize);
        while let Some(&top) = self.stack.last() {
            if top.key() > x {
                break;
            }
            if n == steps() {
                self.seek(x, &mut got, overlap);
                break;
            }
            self.stack.pop();
            self.push_left(&top.r);
            if overlap {
                visit!(overlap, 1);
            } else {
                visit!(steps, 1);
            }
            let f = Walk::fold_of(top);
            got = got.max(Some(f.front));
            self.push_fold(f);
            n += 1;
        }
        got
    }

    /// The seek: one range max over the keys it jumps (all but the last one at or below `x`), a lookup of that one, and the cursor set above `x`. Its node reads count as the overlap phase's when `overlap`.
    fn seek(&mut self, x: i64, got: &mut Option<i64>, overlap: bool) {
        visit!(seeks, 1);
        #[cfg(test)]
        let before = super::visits::visits().nodes;
        let k2 = self.idx.last_where(|k| k <= x).expect("a key remains at or below x");
        // The old window entry lies at or below `pos`, below the last key: it is folded into `rest`.
        if let Some(old) = self.w {
            self.rest = self.rest.max(Some(old.front));
        }
        let jumped = self.idx.max_front(self.pos, Some(k2.key()), None);
        self.rest = self.rest.max(jumped);
        let f2 = Walk::fold_of(k2);
        *got = (*got).max(jumped).max(Some(f2.front));
        self.w = Some(f2);
        self.pos = Some(f2.key);
        self.stack.clear();
        let mut link = &self.idx.root;
        while let Some(n) = rd(link) {
            if n.key() > x {
                self.stack.push(n);
                link = &n.l;
            } else {
                link = &n.r;
            }
        }
        #[cfg(test)]
        if overlap {
            visit!(overlap, super::visits::visits().nodes - before);
        }
        #[cfg(not(test))]
        let _ = overlap;
    }

    /// The largest front folded so far, leaving out the window's entry when `skip`.
    fn all_but(&self, skip: bool) -> Option<i64> {
        if skip { self.rest } else { self.rest.max(self.w.map(|f| f.front)) }
    }

    /// Whether c* is the window's entry: the newest folded entry below `k`, when it is a chain with `join` that ends at `k` and takes the booking on time.
    fn cstar(&self, k: i64) -> bool {
        self.q.joins && self.w.is_some_and(|f| f.key < k && f.join_end == Some(k)) && self.q.open(k)
    }

    /// The front of the regions that hold `k`, c* left out, and the Stop's: where `held_until` goes, but for the regions that start after `k`.
    fn hop(&self, k: i64) -> Option<i64> {
        let holders = self.all_but(self.cstar(k)).filter(|&f| f > k);
        holders.max(self.q.stop_holds(k))
    }

    /// The front of the regions that start after `k0` and that the owner may already have handed (start below the horizon and below the first open join end).
    fn handed(&self, k0: i64) -> Option<i64> {
        let b = self.idx.pred(self.q.horizon)?.region.start();
        if b <= k0 {
            return None;
        }
        let j = self.idx.first_open_join(Some(b), &|e| self.q.open(e));
        let hi = self.q.horizon.min(j.unwrap_or(i64::MAX));
        self.idx.max_front(Some(k0), Some(hi), None)
    }

    /// `first_free` on this walk. The handed term is read on the first hop only: that hop's target is past every handed front.
    fn first_free(&mut self, k0: i64, with_handed: bool) -> Option<i64> {
        let mut k = k0;
        self.advance(k, false);
        let mut t = self.hop(k);
        if with_handed {
            t = t.max(self.handed(k));
        }
        let mut counted = 0usize;
        loop {
            let Some(tt) = t else { return Some(k) };
            if tt == i64::MAX {
                return None;
            }
            debug_assert!(tt > k, "a hop that does not move");
            let counts = self.peek_key() == Some(tt);
            k = tt;
            self.advance(k, false);
            counted = if counts { counted + 1 } else { 0 };
            if counts && counted >= steps() {
                if self.q.stop_holds(k).is_some() {
                    visit!(skips_refused, 1);
                } else {
                    debug_assert_eq!(self.all_but(false), self.w.map(|f| f.front), "the guard: the window holds the landing entry's front");
                    let cap = self.q.stop.map_or(i64::MAX, |(s, _)| if s > k { s } else { i64::MAX });
                    visit!(skips, 1);
                    let (end, cut) = self.idx.stretch_end_cut(k, cap);
                    if cut && cap != i64::MAX {
                        visit!(skips_capped, 1);
                    }
                    t = Some(end);
                    counted = 0;
                    continue;
                }
            }
            t = self.hop(k);
        }
    }

    /// The largest front among the regions keyed in `(k, front)`, and the Stop's if it meets `[k, front)`.
    fn met(&mut self, k: i64, front: i64) -> Option<i64> {
        let keys = self.advance(front - 1, true);
        let stop = self.q.stop.filter(|&(s, f)| s < front && k < f).map(|(_, f)| f);
        keys.max(stop)
    }
}

impl Index {
    /// The first sample at or after `k0` that no region holds (RM-15, RM-16).
    pub(super) fn first_free(&self, k0: i64, q: &Query<'_>) -> Option<i64> {
        Walk::new(self, q).first_free(k0, true)
    }

    /// The first sample at or after `from` where a booking of `len` fits (RM-15): `first_free`, then its front tested against the regions, jumping past what it meets. `fits` gates the transmit clock (RM-14, UR-21) on `from` before the walk and on each candidate before its front.
    pub(super) fn place(&self, from: i64, len: Option<i64>, q: &Query<'_>, fits: &dyn Fn(i64, Option<i64>) -> Result<(), i128>) -> Result<i64, super::MoveRefusal> {
        use super::MoveRefusal;
        debug_assert_eq!(q.joins, len.is_some(), "a booking can join only when it has a length");
        let mut walk = Walk::new(self, q);
        let (mut from, mut handed) = (from, true);
        fits(from, len).map_err(MoveRefusal::ClockRange)?;
        loop {
            let k = walk.first_free(from, handed).ok_or(MoveRefusal::Overlap)?;
            handed = false;
            fits(k, len).map_err(MoveRefusal::ClockRange)?;
            let joined = walk.cstar(k);
            let front = predicted_front(&PACKETS, q.gap, k, len, joined).ok_or(MoveRefusal::Overlap)?;
            match walk.met(k, front) {
                Some(i64::MAX) => return Err(MoveRefusal::Overlap),
                Some(next) => {
                    debug_assert!(next > k, "a placement that does not move");
                    from = next;
                }
                None => return Ok(k),
            }
        }
    }
}
