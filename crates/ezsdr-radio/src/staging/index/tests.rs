//! X, the index's tests (#146 B2): the model test against a sorted `Vec` with the hop reference transcribed from today's `held_until` and `place`, the witnesses, the depth and visit bounds and the
//! I1 assertions. Visit counts, never times; every generator is seeded and its seed printed on failure.

use super::*;
use crate::staging::Points;
use crate::staging::visits::{self, Visits};

const M: i64 = i64::MAX;

fn chain(start: i64, len: i64, front: i64, join: bool) -> Region {
    Region::Chain(Chain { start, end: start + len, joined: Points::new(), front, join })
}

fn repeat(start: i64) -> Region {
    Region::Chain(Chain { start, end: M, joined: Points::new(), front: M, join: false })
}

fn ended(start: i64, front: i64) -> Region {
    Region::Ended(Ended { start, front, floor: i64::MIN })
}

/// A tree whose shape the priorities fix: the larger priority is nearer the root.
fn tree(entries: &[(u64, Region)]) -> Index {
    let mut idx = Index::new();
    for (i, (prio, region)) in entries.iter().enumerate() {
        idx.insert_with(*prio, i as u64 + 1, region.clone());
    }
    idx.check();
    idx
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    fn range(&mut self, n: i64) -> i64 {
        self.below(n as u64) as i64
    }

    /// True once in `n`.
    fn coin(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// The invariants a record keeps: sorted distinct keys, I1, J4, a chain's front past its end by the close gap, an ended region's front past its start.
fn valid(v: &[Entry]) -> bool {
    let each = v.iter().all(|e| match &e.region {
        Region::Chain(c) => c.start < c.end && (c.end == M || c.front >= c.end + 3),
        Region::Ended(x) => x.front > x.start,
    });
    each && v.windows(2).all(|w| {
        w[0].region.start() < w[1].region.start()
            && match &w[0].region {
                Region::Chain(c) => w[1].region.start() >= c.end && (!c.join || w[1].region.start() >= c.front),
                Region::Ended(_) => true,
            }
    })
}

// ---- the reference: today's scans, over a sorted Vec ----

struct Env<'a> {
    stop: Option<(i64, i64)>,
    joins: bool,
    now: i64,
    jb: &'a dyn Fn(i64) -> i64,
    horizon: i64,
    gap: Option<i64>,
}

impl Env<'_> {
    fn query(&self) -> Query<'_> {
        Query { stop: self.stop, joins: self.joins, now: self.now, join_by: self.jb, horizon: self.horizon, gap: self.gap }
    }
}

fn join_at(e: &Entry) -> Option<i64> {
    match &e.region {
        Region::Chain(c) if c.join => Some(c.end),
        _ => None,
    }
}

fn ref_may_be_handed(v: &[Entry], start: i64, env: &Env) -> bool {
    start < env.horizon && !v.iter().any(|x| matches!(&x.region, Region::Chain(c) if c.join && c.end <= start && env.now <= (env.jb)(c.end)))
}

fn ref_held_until(v: &[Entry], k: i64, env: &Env) -> Option<i64> {
    v.iter()
        .filter(|e| e.region.start() <= k && k < e.region.front() && !(env.joins && join_at(e) == Some(k) && env.now <= (env.jb)(k)))
        .map(|e| e.region.front())
        .chain(v.iter().filter(|e| k < e.region.start() && ref_may_be_handed(v, e.region.start(), env)).map(|e| e.region.front()))
        .chain(env.stop.filter(|&(s, f)| s <= k && k < f).map(|(_, f)| f))
        .max()
}

thread_local! {
    /// What the reference's hops met: [c* left out of a hop, a placement joined c*, a closed-short overhang of 3 000 or more held a hop].
    static REF_HITS: std::cell::Cell<[u64; 3]> = const { std::cell::Cell::new([0; 3]) };
}

fn ref_hit(i: usize) {
    REF_HITS.with(|c| {
        let mut h = c.get();
        h[i] += 1;
        c.set(h);
    });
}

fn ref_first_free(v: &[Entry], mut k: i64, env: &Env) -> Option<i64> {
    while let Some(front) = ref_held_until(v, k, env) {
        if env.joins && v.iter().any(|e| join_at(e) == Some(k) && e.region.start() <= k && k < e.region.front() && env.now <= (env.jb)(k)) {
            ref_hit(0);
        }
        if v.iter().any(|e| matches!(&e.region, Region::Chain(c) if c.end < M && c.front - c.end >= 3000 && c.end <= k && k < c.front)) {
            ref_hit(2);
        }
        if front == M {
            return None;
        }
        k = front;
    }
    Some(k)
}

fn ref_place(v: &[Entry], mut from: i64, len: Option<i64>, env: &Env) -> Option<i64> {
    loop {
        let k = ref_first_free(v, from, env)?;
        let join = len.and_then(|_| v.iter().position(|e| matches!(&e.region, Region::Chain(c) if c.join && c.end == k) && env.now <= (env.jb)(k)));
        let front = predicted_front(&PACKETS, env.gap, k, len, join.is_some())?;
        if join.is_some() {
            ref_hit(1);
        }
        let met = v
            .iter()
            .enumerate()
            .filter(|(i, e)| Some(*i) != join && e.region.start() < front && k < e.region.front())
            .map(|(_, e)| e.region.front())
            .chain(env.stop.filter(|&(s, f)| s < front && k < f).map(|(_, f)| f))
            .max();
        match met {
            Some(M) => return None,
            Some(next) => from = next,
            None => return Some(k),
        }
    }
}

fn ref_stretch_end(v: &[Entry], s0: i64, cap: i64) -> i64 {
    let mut i = v.iter().position(|e| e.region.start() == s0).unwrap();
    while i + 1 < v.len() && v[i + 1].region.start() < cap && v[i].region.front() == v[i + 1].region.start() {
        i += 1;
    }
    v[i].region.front()
}

fn ref_range_max(v: &[Entry], lo: Option<i64>, hi: Option<i64>, skip: Option<i64>, ended_only: bool) -> Option<i64> {
    v.iter()
        .filter(|e| lo.is_none_or(|l| e.region.start() > l) && hi.is_none_or(|h| e.region.start() < h) && Some(e.region.start()) != skip && (!ended_only || !e.region.is_chain()))
        .map(|e| e.region.front())
        .max()
}

fn ref_first_open_join(v: &[Entry], b: Option<i64>, theta: i64) -> Option<i64> {
    v.iter().filter(|e| b.is_none_or(|b| e.region.start() < b)).filter_map(|e| e.region.join_end()).filter(|&end| end >= theta).min()
}

// ---- generators ----

/// A layout of `n` entries that keeps the invariants; `adjacent` is how often one entry's front is the next key (stretches for the skip).
fn layout(rng: &mut Rng, n: usize, adjacent: u64) -> Vec<Region> {
    let mut out = Vec::new();
    // Entries at the bottom of the key space.
    if rng.coin(5) {
        out.push(ended(i64::MIN, i64::MIN + 1));
        out.push(chain(i64::MIN + 1, 5, i64::MIN + 9, rng.coin(2)));
    } else if rng.coin(8) {
        out.push(ended(i64::MIN, i64::MIN + 1 + rng.range(30)));
    }
    let mut pos = rng.range(50);
    for _ in 0..n {
        let adj = !rng.coin(adjacent);
        if rng.coin(40) {
            // A closed-short overhang: a chain whose front is 3 000 or more past its end, over the entries that follow (stretches, join ends).
            let len = 1 + rng.range(60);
            let front = pos + len + 3000 + rng.range(1500);
            out.push(chain(pos, len, front, false));
            pos += len + rng.range(2500);
        } else if rng.coin(4) {
            let front = pos + 1 + rng.range(60);
            out.push(ended(pos, front));
            pos = if adj { front } else { pos + 1 + rng.range(front - pos + 20) };
        } else {
            let (len, join) = (1 + rng.range(60), rng.coin(2));
            let front = pos + len + 3 + rng.range(5);
            out.push(chain(pos, len, front, join));
            pos = if adj {
                front
            } else if join {
                front + rng.range(30)
            } else if rng.coin(2) {
                pos + len + rng.range(front - pos - len + 1)
            } else {
                front + rng.range(40)
            };
        }
    }
    if rng.coin(5) {
        out.push(repeat(pos));
    } else {
        if rng.coin(8) {
            out.push(ended(M - 300, M));
        }
        // Finite chains near the top: the first leaves a front below the top, the second saturates it.
        if rng.coin(5) {
            out.push(chain(M - 2000, 100 + rng.range(60), 0, rng.coin(2)));
            let Some(Region::Chain(c)) = out.last_mut() else { unreachable!() };
            c.front = c.end + 3 + rng.range(5);
        }
        if rng.coin(5) {
            out.push(chain(M - 30, 20, M, rng.coin(2)));
        }
    }
    out
}

fn random_region(rng: &mut Rng, key: i64) -> Region {
    if rng.coin(3) {
        ended(key, key + 1 + rng.range(50))
    } else {
        let len = 1 + rng.range(50);
        let join = rng.coin(2);
        let over = if !join && rng.coin(12) { 3000 + rng.range(1500) } else { 0 };
        chain(key, len, key + len + 3 + over + rng.range(5), join)
    }
}

/// A changed copy of a region, same start.
fn mutated(rng: &mut Rng, r: &Region) -> Region {
    match r {
        Region::Ended(e) => ended(e.start, e.start + 1 + rng.range(60)),
        Region::Chain(c) if c.end == M || c.start > M / 2 => r.clone(),
        Region::Chain(c) => {
            let len = (c.end - c.start + rng.range(21) - 10).max(1);
            let over = if rng.coin(12) { 3000 } else { 0 };
            let front = c.start + len + 3 + over + rng.range(8);
            chain(c.start, len, front, if rng.coin(3) { !c.join } else { c.join })
        }
    }
}

struct Model {
    idx: Index,
    v: Vec<Entry>,
}

impl Model {
    fn new(prio: Option<u64>, seed: u64) -> Model {
        let mut idx = Index::new();
        idx.reseed(seed);
        match prio {
            Some(0) => idx.prio = Prio::Constant(7),
            Some(_) => idx.prio = Prio::Rising,
            None => {}
        }
        Model { idx, v: Vec::new() }
    }

    fn insert(&mut self, seq: u64, region: Region) {
        let e = Entry { seq, region: region.clone() };
        let at = self.v.partition_point(|x| x.region.start() < region.start());
        self.v.insert(at, e);
        self.idx.insert(seq, region);
    }

    fn can_insert(&self, region: &Region) -> bool {
        if self.v.iter().any(|e| e.region.start() == region.start()) {
            return false;
        }
        let mut c = self.v.clone();
        let at = c.partition_point(|x| x.region.start() < region.start());
        c.insert(at, Entry { seq: 0, region: region.clone() });
        valid(&c)
    }

    fn remove(&mut self, key: i64) -> Entry {
        let at = self.v.iter().position(|e| e.region.start() == key).unwrap();
        let e = self.v.remove(at);
        assert_eq!(self.idx.remove(key).as_ref(), Some(&e));
        e
    }

    fn can_replace(&self, key: i64, region: &Region) -> bool {
        let mut c = self.v.clone();
        let at = c.iter().position(|e| e.region.start() == key).unwrap();
        c[at].region = region.clone();
        valid(&c)
    }

    fn update(&mut self, key: i64, region: Region) {
        let at = self.v.iter().position(|e| e.region.start() == key).unwrap();
        self.v[at].region = region.clone();
        self.idx.update(key, |e| e.region = region);
    }

    fn check(&self, what: &str) {
        self.idx.check();
        let got: Vec<&Entry> = self.idx.entries();
        let want: Vec<&Entry> = self.v.iter().collect();
        assert_eq!(got, want, "{what}");
    }
}

/// A key not held, in `[0, top)`.
fn free_key(rng: &mut Rng, m: &Model, top: i64) -> Option<i64> {
    (0..8).map(|_| rng.range(top)).find(|k| !m.v.iter().any(|e| e.region.start() == *k))
}

fn points(rng: &mut Rng, v: &[Entry], n: usize) -> Vec<i64> {
    let mut out = vec![i64::MIN, i64::MIN + 1, M - 1, M, 0];
    for _ in 0..n {
        if v.is_empty() {
            break;
        }
        let e = &v[rng.below(v.len() as u64) as usize].region;
        let base = match (rng.below(4), e) {
            (0, _) => e.start(),
            (1, Region::Chain(c)) => c.end,
            _ => e.front(),
        };
        out.push(base.saturating_add(rng.range(3) - 1));
    }
    out
}

fn probe_lookups(rng: &mut Rng, m: &Model, what: &str) {
    let v = &m.v;
    let pts = points(rng, v, 10);
    for &x in &pts {
        let by = |f: &dyn Fn(i64) -> bool| v.iter().filter(|e| f(e.region.start())).last();
        assert_eq!(m.idx.pred(x), by(&|k| k < x), "{what}: pred({x})");
        assert_eq!(m.idx.floor(x), by(&|k| k <= x), "{what}: floor({x})");
        assert_eq!(m.idx.succ(x), v.iter().find(|e| e.region.start() > x), "{what}: succ({x})");
        assert_eq!(m.idx.get(x), v.iter().find(|e| e.region.start() == x), "{what}: get({x})");
        let ended_prefix = ref_range_max(v, None, x.checked_add(1), None, true);
        assert_eq!(m.idx.max_ended_front(x), ended_prefix, "{what}: max_ended_front({x})");
    }
    assert_eq!(m.idx.rightmost(), v.last(), "{what}: rightmost");
    for _ in 0..6 {
        let (a, b) = (pts[rng.below(pts.len() as u64) as usize], pts[rng.below(pts.len() as u64) as usize]);
        let (lo, hi) = (if rng.coin(5) { None } else { Some(a) }, if rng.coin(5) { None } else { Some(b) });
        let skip = if rng.coin(2) && !v.is_empty() { Some(v[rng.below(v.len() as u64) as usize].region.start()) } else { None };
        assert_eq!(m.idx.max_front(lo, hi, skip), ref_range_max(v, lo, hi, skip, false), "{what}: max_front({lo:?}, {hi:?}, skip {skip:?})");
        let chains: Vec<i64> = v.iter().filter(|e| e.region.is_chain() && lo.is_none_or(|l| e.region.start() > l) && hi.is_none_or(|h| e.region.start() < h)).map(|e| e.region.start()).collect();
        assert_eq!(m.idx.chain_keys(lo, hi), chains, "{what}: chain_keys({lo:?}, {hi:?})");
        let theta = if rng.coin(8) { i64::MIN } else { pts[rng.below(pts.len() as u64) as usize] };
        let b = if rng.coin(4) { None } else { Some(b) };
        assert_eq!(m.idx.first_open_join(b, &|e| e >= theta), ref_first_open_join(v, b, theta), "{what}: first_open_join({b:?}, theta {theta})");
    }
    if !v.is_empty() {
        for _ in 0..4 {
            let s0 = v[rng.below(v.len() as u64) as usize].region.start();
            let cap = if rng.coin(3) { M } else { (s0 + 1).max(pts[rng.below(pts.len() as u64) as usize]) };
            assert_eq!(m.idx.stretch_end(s0, cap), ref_stretch_end(v, s0, cap), "{what}: stretch_end({s0}, {cap})");
        }
    }
    let by_seq = |chains: bool| {
        let mut x: Vec<&Entry> = v.iter().filter(|e| e.region.is_chain() == chains).collect();
        x.sort_by_key(|e| e.seq);
        x.into_iter().map(|e| e.region.clone()).collect::<Vec<_>>()
    };
    let (c, e): (Vec<Region>, Vec<Region>) = (m.idx.chains().into_iter().map(|c| Region::Chain(c.clone())).collect(), m.idx.ended().into_iter().map(|x| Region::Ended(*x)).collect());
    assert_eq!((c, e), (by_seq(true), by_seq(false)), "{what}: arrival order");
}

/// One random hop question, asked of the walk and of the reference at `STEPS` 1 and 32.
fn probe_hops(rng: &mut Rng, m: &Model, what: &str, cover: &mut Cover) {
    let v = &m.v;
    let pts = points(rng, v, 6);
    let pick = |rng: &mut Rng| pts[rng.below(pts.len() as u64) as usize];
    let theta = match rng.below(4) {
        0 => i64::MIN,
        1 => M,
        _ => pick(rng),
    };
    let jb = move |e: i64| if e >= theta { M } else { i64::MIN };
    let stop = if rng.coin(2) {
        None
    } else {
        let s = pick(rng).max(i64::MIN + 2);
        Some((s, s.saturating_add(1 + rng.range(120))))
    };
    let horizon = match rng.below(4) {
        0 => i64::MIN,
        1 => M,
        _ => pick(rng),
    };
    let len = if rng.coin(5) { None } else { Some(1 + rng.range(70)) };
    let env = Env { stop, joins: len.is_some(), now: 0, jb: &jb, horizon, gap: if rng.coin(8) { None } else { Some([3, 15, 70][rng.below(3) as usize]) } };
    let k0 = pick(rng);
    let q = env.query();
    for steps in [1, 32] {
        visits::set_steps(steps);
        visits::reset();
        REF_HITS.with(|c| c.set([0; 3]));
        let (want_ff, want_pl) = (ref_first_free(v, k0, &env), ref_place(v, k0, len, &env));
        let (got_ff, got_pl) = (m.idx.first_free(k0, &q), m.idx.place(k0, len, &q, &|_, _| Ok(())).ok());
        assert_eq!((got_ff, got_pl), (want_ff, want_pl), "{what}: first_free/place({k0}, len {len:?}) at STEPS {steps}, stop {stop:?}, horizon {horizon}, theta {theta}, gap {:?}", env.gap);
        for (i, h) in REF_HITS.with(|c| c.get()).into_iter().enumerate() {
            cover.hits[i] += h;
        }
        let t = visits::visits();
        cover.skips += t.skips;
        cover.seeks += t.seeks;
        cover.refused += t.skips_refused;
        cover.capped += t.skips_capped;
        cover.asked += 1;
    }
    visits::set_steps(32);
}

#[derive(Default, Debug)]
struct Cover {
    asked: u64,
    skips: u64,
    seeks: u64,
    refused: u64,
    capped: u64,
    ops: [u64; 6],
    /// The reference's hops: [c* left out, a placement joined c*, an overhang of 3 000 or more held].
    hits: [u64; 3],
    /// Layouts with an entry at the bottom of the key space, a finite chain near the top, and a long overhang.
    layouts: [u64; 3],
}

fn run(seed: u64, prio: Option<u64>, n: usize, ops: usize, hop_every: usize, cover: &mut Cover) {
    let mut rng = Rng(seed);
    let what = format!("seed {seed}, prio {prio:?}");
    let mut m = Model::new(prio, seed);
    let mut regions = layout(&mut rng, n, if seed % 2 == 0 { 8 } else { 3 });
    // Arrival order is not key order.
    for i in (1..regions.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        regions.swap(i, j);
    }
    for r in regions {
        let seq = m.idx.fresh_seq();
        m.insert(seq, r);
    }
    assert!(valid(&m.v), "{what}: the layout");
    cover.layouts[0] += m.v.iter().any(|e| e.region.start() < i64::MIN + 100) as u64;
    cover.layouts[1] += m.v.iter().any(|e| matches!(&e.region, Region::Chain(c) if c.end > M / 2 && c.end < M)) as u64;
    cover.layouts[2] += m.v.iter().any(|e| matches!(&e.region, Region::Chain(c) if c.end < M && c.front - c.end >= 3000)) as u64;
    m.check(&what);
    let top = m.v.last().map_or(100, |e| e.region.start().min(1 << 40) + 200);
    for step in 0..ops {
        let what = format!("{what}, step {step}");
        let op = rng.below(6) as usize;
        match op {
            0 => {
                if let Some(k) = free_key(&mut rng, &m, top) {
                    let r = random_region(&mut rng, k);
                    if m.can_insert(&r) {
                        let seq = m.idx.fresh_seq();
                        m.insert(seq, r);
                        cover.ops[0] += 1;
                    }
                }
            }
            1 if !m.v.is_empty() => {
                let k = m.v[rng.below(m.v.len() as u64) as usize].region.start();
                m.remove(k);
                cover.ops[1] += 1;
            }
            2 if !m.v.is_empty() => {
                let e = &m.v[rng.below(m.v.len() as u64) as usize];
                let (k, r) = (e.region.start(), mutated(&mut rng, &e.region));
                if m.can_replace(k, &r) {
                    m.update(k, r);
                    cover.ops[2] += 1;
                }
            }
            3 if !m.v.is_empty() => {
                // A start that changes: a remove and an insert under the same arrival number.
                let old = m.v[rng.below(m.v.len() as u64) as usize].clone();
                if let Some(nk) = free_key(&mut rng, &m, top) {
                    // An entry at the bottom of the key space is not moved by a subtraction that overflows.
                    let Some(shift) = nk.checked_sub(old.region.start()) else { continue };
                    let moved = match &old.region {
                        Region::Ended(e) => ended(nk, e.front + shift),
                        Region::Chain(c) if c.end == M => repeat(nk),
                        Region::Chain(c) => chain(nk, c.end - c.start, c.front + shift, c.join),
                    };
                    let mut c = m.v.clone();
                    c.retain(|e| e.region.start() != old.region.start());
                    let at = c.partition_point(|x| x.region.start() < nk);
                    c.insert(at, Entry { seq: old.seq, region: moved.clone() });
                    if valid(&c) {
                        m.remove(old.region.start());
                        m.insert(old.seq, moved);
                        cover.ops[3] += 1;
                    }
                }
            }
            4 if !m.v.is_empty() => {
                let k = m.v[rng.below(m.v.len() as u64) as usize].region.start();
                let right = m.idx.split_off(k);
                let (lk, rk) = (m.idx.entries().len(), right.entries().len());
                assert_eq!(lk + rk, m.v.len(), "{what}: split sizes");
                m.idx.check();
                right.check();
                assert!(m.idx.entries().iter().all(|e| e.region.start() < k) && right.entries().iter().all(|e| e.region.start() >= k), "{what}: split sides");
                m.idx.append(right);
                cover.ops[4] += 1;
            }
            _ => {
                // The ended regions' prefix and the rest are read in the probes; this op just probes again.
                cover.ops[5] += 1;
            }
        }
        m.check(&what);
        probe_lookups(&mut rng, &m, &what);
        if step % hop_every == 0 {
            probe_hops(&mut rng, &m, &what, cover);
        }
    }
    // Equality by rank: the same regions in the same arrival order, other numbers, other priorities, other shape.
    let mut other = Index::new();
    let mut by_seq: Vec<&Entry> = m.v.iter().collect();
    by_seq.sort_by_key(|e| e.seq);
    let mut ranks: Vec<(i64, u64)> = by_seq.iter().enumerate().map(|(i, e)| (e.region.start(), 1000 + 7 * i as u64)).collect();
    ranks.sort_unstable();
    for (key, seq) in ranks {
        other.insert(seq, m.v.iter().find(|e| e.region.start() == key).unwrap().region.clone());
    }
    assert!(other == m.idx, "{what}: equality by rank");
    assert_eq!(format!("{other:?}"), format!("{:?}", m.idx), "{what}: Debug lists by arrival");
}

/// B2.1: the index answers as a sorted `Vec` does, under random priorities, all equal and rising ones, at `STEPS` 1 and 32.
#[test]
fn index_answers_as_a_sorted_vec() {
    let mut cover = Cover::default();
    for seed in 0..200 {
        run(seed, None, 100 + (seed as usize % 5) * 25, 1000, 3, &mut cover);
    }
    for seed in 100..124 {
        run(seed, Some(seed % 2), 30, 250, 3, &mut cover);
    }
    // Large and packed: stretches longer than `STEPS`, and hops over many keys.
    for seed in 200..208 {
        run(seed, None, 700, 60, 3, &mut cover);
    }
    for seed in 300..304 {
        run(seed, None, 5000, 12, 2, &mut cover);
    }
    eprintln!("B2.1 coverage: {cover:?}");
    assert!(cover.asked > 500 && cover.skips > 20 && cover.seeks > 200 && cover.refused > 0 && cover.capped > 0, "coverage: {cover:?}");
    assert!(cover.hits.iter().all(|&h| h > 20) && cover.layouts.iter().all(|&l| l > 20), "coverage of the edges: {cover:?}");
    assert!(cover.ops.iter().all(|&n| n > 50), "every operation ran: {cover:?}");
}

// ---- witnesses ----

/// W-pull: each aggregate pulls both of its operands.
#[test]
fn a_node_pulls_every_operand_of_every_aggregate() {
    // The right child's front counts (#14).
    assert_eq!(tree(&[(10, ended(50, 60)), (5, ended(100, 500))]).agg_at(50).max_front, 500);
    // The right child's join end counts (#15).
    assert_eq!(tree(&[(10, ended(50, 60)), (5, chain(200, 40, 244, true))]).agg_at(50).max_join_end, Some(240));
    // The left child's key is the first (#16).
    assert_eq!(tree(&[(10, ended(50, 60)), (5, ended(10, 20))]).agg_at(50).first_key, 10);
    // The right child's front is the last (#17).
    assert_eq!(tree(&[(10, ended(50, 60)), (5, ended(100, 500))]).agg_at(50).last_front, 500);
    // The right child's chain counts (#20).
    assert!(tree(&[(10, ended(50, 60)), (5, chain(100, 40, 144, false))]).agg_at(50).has_chain);
    // The right child's ended front counts (#21).
    assert_eq!(tree(&[(10, chain(50, 10, 63, false)), (5, ended(100, 500))]).agg_at(50).max_ended_front, Some(500));
    // And none is invented.
    let a = tree(&[(10, ended(50, 60)), (5, ended(100, 500))]).agg_at(50);
    assert_eq!((a.max_join_end, a.has_chain, a.max_ended_front), (None, false, Some(500)));
}

/// W-J: the left subtree's open end wins over the node's own (#24).
#[test]
fn j_takes_the_leftmost_open_end() {
    let idx = tree(&[(10, chain(100, 40, 144, true)), (5, chain(10, 40, 53, true))]);
    assert_eq!(idx.first_open_join(None, &|_| true), Some(50));
    // Closed on the left: the node's own.
    assert_eq!(idx.first_open_join(None, &|e| e >= 100), Some(140));
    // The bound leaves the node out.
    assert_eq!(idx.first_open_join(Some(100), &|_| true), Some(50));
    // No join chain at all is not "open" (#25).
    assert_eq!(tree(&[(10, ended(100, 150)), (5, ended(10, 50))]).first_open_join(None, &|_| true), None);
    assert_eq!(tree(&[(10, chain(100, 40, 144, true)), (5, ended(10, 50))]).first_open_join(None, &|_| true), Some(140));
}

/// J counts the left child it reads, closed or not.
#[test]
fn j_counts_the_left_child_it_reads() {
    let idx = tree(&[(10, chain(100, 40, 144, true)), (5, chain(10, 40, 53, true))]);
    visits::reset();
    assert_eq!(idx.first_open_join(None, &|_| false), None);
    assert_eq!(visits::visits().nodes, 2, "the root and its left child");
}

/// W-adj: a pair that is not adjacent ends the stretch (#18, #19).
#[test]
fn a_stretch_ends_where_a_front_is_not_the_next_key() {
    assert_eq!(tree(&[(10, ended(44, 88)), (5, ended(0, 40))]).stretch_end(0, M), 40);
    assert_eq!(tree(&[(10, ended(44, 88)), (5, ended(90, 120))]).stretch_end(44, M), 88);
    // Adjacent all the way.
    assert_eq!(tree(&[(10, ended(44, 88)), (5, ended(0, 44)), (4, ended(88, 120))]).stretch_end(0, M), 120);
}

/// `chain_keys` of the 35 join chains of W-cap.
fn stretch_of_chains(n: i64) -> Index {
    let mut idx = Index::new();
    idx.reseed(1);
    for i in 0..n {
        let seq = idx.fresh_seq();
        idx.insert(seq, chain(44 * i, 40, 44 * i + 44, true));
    }
    idx.check();
    idx
}

fn walk_events(idx: &Index, stop: Option<(i64, i64)>, from: i64) -> (Option<i64>, Visits) {
    let jb = |_: i64| i64::MAX;
    let q = Query { stop, joins: true, now: 0, join_by: &jb, horizon: i64::MIN, gap: Some(3) };
    visits::set_steps(32);
    visits::reset();
    let at = idx.first_free(from, &q);
    (at, visits::visits())
}

/// W-cap (Failing-first): the skip at 1408 lands at the Stop's start 1452, the descent's return, and the answer is the open join end 1536.
#[test]
fn a_skip_stops_below_the_stop_region() {
    let idx = stretch_of_chains(35);
    assert_eq!(idx.stretch_end(1408, 1452), 1452, "the descent's return");
    let (at, v) = walk_events(&idx, Some((1452, 1536)), 0);
    eprintln!("W-cap: first_free = {at:?}; {v:?}");
    assert_eq!(at, Some(1536));
    assert_eq!((v.skips, v.skips_capped, v.skips_refused), (1, 1, 0));
    // Without a Stop the whole stretch is one skip: the front of the last chain.
    let (at, v) = walk_events(&idx, None, 0);
    assert_eq!((at, v.skips, v.skips_capped), (Some(1540), 1, 0));
}

/// W-guard (Failing-first): the Stop holds the landing key 1408, so the hop is taken one by one: one refusal, and the answer is the Stop's front 1536.
#[test]
fn a_skip_is_refused_where_the_stop_holds_the_landing_key() {
    let idx = stretch_of_chains(35);
    let (at, v) = walk_events(&idx, Some((1408, 1536)), 0);
    eprintln!("W-guard: first_free = {at:?}; {v:?}");
    assert_eq!(at, Some(1536));
    assert_eq!((v.skips, v.skips_refused), (0, 1));
}

/// A stretch that ends by itself at a front that is some later key is not capped (Opus n1): the last member's front 1452 is a key, but not the next one.
#[test]
fn a_stretch_that_ends_on_a_later_key_is_not_capped() {
    let mut idx = stretch_of_chains(33);
    for (i, r) in [ended(1452, 1600), ended(1500, 1510), ended(1600, 1610)].into_iter().enumerate() {
        idx.insert(100 + i as u64, r);
    }
    let (at, v) = walk_events(&idx, Some((1480, 1490)), 0);
    assert_eq!(at, Some(1610));
    assert_eq!((v.skips, v.skips_capped), (1, 0));
}

/// The same where the Stop starts one past the landing key, so the pruned stop at the cap is reached: the next key 1460 is not the member's front 1452, whatever the tree's shape.
#[test]
fn a_pruned_stop_at_the_cap_is_a_cut_only_at_the_adjacent_key() {
    for seed in 0..40 {
        let mut idx = Index::new();
        idx.reseed(seed);
        for i in 0..33 {
            let seq = idx.fresh_seq();
            idx.insert(seq, chain(44 * i, 40, 44 * i + 44, true));
        }
        idx.insert(100, ended(1460, 1470));
        let (at, v) = walk_events(&idx, Some((1409, 1500)), 0);
        assert_eq!((at, v.skips, v.skips_capped), (Some(1500), 1, 0), "seed {seed}");
    }
}

/// W9: a Stop below the landing key caps nothing: the stretch is taken whole.
#[test]
fn a_stop_below_the_landing_key_does_not_cap_the_skip() {
    let mut idx = Index::new();
    idx.reseed(1);
    for i in 0..40 {
        let seq = idx.fresh_seq();
        idx.insert(seq, chain(100 + 44 * i, 40, 100 + 44 * i + 44, true));
    }
    let (at, v) = walk_events(&idx, Some((0, 50)), 100);
    eprintln!("W9: first_free = {at:?}; {v:?}");
    assert_eq!((at, v.skips, v.skips_capped), (Some(100 + 44 * 40), 1, 0));
}

/// W-cap-far: a Stop far above the stretch cuts nothing, so the skip is not "capped" (the counter says what the Stop did).
#[test]
fn a_stop_far_above_the_stretch_does_not_count_as_a_cap() {
    let idx = stretch_of_chains(35);
    let (at, v) = walk_events(&idx, Some((10_000, 10_100)), 0);
    assert_eq!(at, Some(1540));
    assert_eq!((v.skips, v.skips_capped, v.skips_refused), (1, 0, 0));
}

/// The overlap phase's seek counts its node reads: 2 000 packed regions under one long booking take `STEPS` steps and a seek, and the count must be the steps plus the seek's nodes, not a linear fold.
#[test]
fn the_overlap_seek_counts_its_node_reads() {
    let mut idx = Index::new();
    idx.reseed(1);
    let n = 2000;
    for i in 0..n {
        let seq = idx.fresh_seq();
        idx.insert(seq, ended(10_000 + 10 * i, 10_010 + 10 * i));
    }
    let len = 40_000;
    assert!(predicted_front(&PACKETS, Some(3), 0, Some(len), false).unwrap() > 10_000 + 10 * n, "the booking spans every region");
    let jb = |_: i64| i64::MIN;
    let q = Query { stop: None, joins: true, now: 0, join_by: &jb, horizon: i64::MIN, gap: Some(3) };
    visits::set_steps(32);
    visits::reset();
    assert_eq!(idx.place(0, Some(len), &q, &|_, _| Ok(())), Ok(10_000 + 10 * n));
    let v = visits::visits();
    eprintln!("overlap: {v:?}");
    assert_eq!(v.seeks, 1);
    assert!(v.overlap > 32, "the seek's nodes are in the count: {}", v.overlap);
    assert!(v.overlap <= 32 + 8 * log2(n as usize) as u64, "the overlap phase is steps plus a seek: {}", v.overlap);
}

/// An update of a key that is not there answers `None` (the I1 assertion belongs to a found entry), and an update reads exactly the nodes on its path: the assertions are not part of the cost.
#[test]
fn the_assertions_read_no_counted_node_and_a_missing_update_is_none() {
    let mut idx = Index::new();
    idx.insert(1, chain(0, 100, 103, false));
    assert_eq!(idx.update(50, |_| ()), None);
    let (mut idx, _) = grown(2000, true, true);
    let seq = idx.fresh_seq();
    idx.insert(seq, ended(5, 8));
    let path = |idx: &Index, key: i64| {
        let (mut n, mut link) = (0u64, idx.root.as_deref());
        while let Some(node) = link {
            n += 1;
            link = match key.cmp(&node.key()) {
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Less => node.l.as_deref(),
                std::cmp::Ordering::Greater => node.r.as_deref(),
            };
        }
        n
    };
    let (p10, p11) = (path(&idx, 10), path(&idx, 11));
    visits::reset();
    assert_eq!(idx.update(10, |e| e.region = chain(10, 2, 15, false)), Some(()));
    assert_eq!(visits::visits().nodes, p10, "an update reads its path and no more");
    visits::reset();
    assert_eq!(idx.update(11, |_| ()), None);
    assert_eq!(visits::visits().nodes, p11, "a missing update reads its path and no more");
}

// ---- depth and visits ----

fn log2(n: usize) -> usize {
    usize::BITS as usize - n.leading_zeros() as usize
}

fn grown(n: i64, rising: bool, seeded: bool) -> (Index, u64) {
    let mut idx = Index::new();
    if seeded {
        idx.reseed(1);
    }
    let seed = idx.seed();
    for i in 0..n {
        let k = if rising { 10 * i } else { 10 * (n - i) };
        let seq = idx.fresh_seq();
        idx.insert(seq, chain(k, 1, k + 4, false));
    }
    (idx, seed)
}

/// The most node reads a `pred` or a range max takes over 1 000 random queries.
fn worst_query(idx: &Index, n: i64, seed: u64) -> u64 {
    let mut rng = Rng(seed);
    let mut worst = 0;
    for _ in 0..1000 {
        let (a, b) = (rng.range(10 * n), rng.range(10 * n));
        let before = visits::visits().nodes;
        idx.pred(a);
        worst = worst.max(visits::visits().nodes - before);
        let before = visits::visits().nodes;
        idx.max_front(Some(a.min(b)), Some(a.max(b)), None);
        worst = worst.max(visits::visits().nodes - before);
    }
    worst
}

/// B2.2: the depth is logarithmic; the small sizes are asserted before the large one is built, so a degenerate priority fails by assertion.
#[test]
fn index_depth_is_logarithmic() {
    for seeded in [true, false] {
        let mut worst = Vec::new();
        for n in [512, 2000, 20000] {
            for rising in [true, false] {
                let (idx, seed) = grown(n, rising, seeded);
                let depth = idx.depth();
                let bound = 6 * log2(n as usize);
                let what = if seeded { format!("n = {n}, rising {rising}, seeded 1") } else { format!("n = {n}, rising {rising}, unseeded seed {seed} (replay with reseed({seed}))") };
                assert!(depth <= bound, "{what}: depth {depth}");
                if seeded && rising {
                    visits::reset();
                    worst.push(worst_query(&idx, n, 7));
                    assert!(*worst.last().unwrap() <= bound as u64, "{what}: a query read {} nodes", worst.last().unwrap());
                }
            }
        }
        if seeded {
            eprintln!("B2.2 seeded 1: worst query reads {worst:?} nodes at n = 512, 2000, 20000");
            assert!(worst[2] <= 2 * worst[1], "reads grow with n: {worst:?}");
        }
    }
}

#[test]
fn two_fresh_indexes_draw_different_priorities() {
    let mut a = Index::new();
    let mut b = Index::new();
    for k in 0..64 {
        let (sa, sb) = (a.fresh_seq(), b.fresh_seq());
        a.insert(sa, ended(k * 10, k * 10 + 5));
        b.insert(sb, ended(k * 10, k * 10 + 5));
    }
    let (pa, pb): (Vec<u64>, Vec<u64>) = ((0..64).map(|k| a.prio_at(k * 10)).collect(), (0..64).map(|k| b.prio_at(k * 10)).collect());
    assert_ne!(pa, pb);
}

/// A tree dropped while 100 000 deep does not overflow the stack: the drop is iterative.
#[test]
fn a_degenerate_index_drops_without_recursion() {
    let mut idx = Index::new();
    // Rising priorities with falling keys make a spine to the right; only the drop walks it.
    for i in 0..100_000i64 {
        idx.insert_with(i as u64, i as u64 + 1, ended(-i * 10, -i * 10 + 5));
    }
    drop(idx);
}

// ---- I1 ----

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "I1")]
fn an_entry_inside_a_chain_s_payload_trips_i1() {
    let mut idx = Index::new();
    idx.insert(1, chain(0, 100, 103, false));
    idx.insert(2, ended(50, 60));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "I1")]
fn a_chain_lengthened_over_a_later_key_trips_i1() {
    let mut idx = Index::new();
    idx.insert(1, chain(0, 20, 23, false));
    idx.insert(2, ended(100, 110));
    idx.update(0, |e| e.region = chain(0, 150, 153, false));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "close gap")]
fn a_join_chain_closer_than_the_close_gap_trips_check() {
    tree(&[(1, chain(0, 10, 11, true))]);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "can join only")]
fn a_place_that_joins_without_a_length_trips_its_assertion() {
    let idx = tree(&[(1, chain(0, 10, 14, true))]);
    let jb = |_: i64| i64::MAX;
    let q = Query { stop: None, joins: true, now: 0, join_by: &jb, horizon: i64::MIN, gap: Some(3) };
    let _ = idx.place(0, None, &q, &|_, _| Ok(()));
}

/// The two parts of an abandon or a prune are put back with every key of the right above every key of the left: a left part that reaches into the right trips the check.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "append: the left part ends below")]
fn append_of_parts_that_overlap_trips_the_check() {
    let mut left = tree(&[(5, ended(100, 150)), (3, ended(300, 340))]);
    let right = tree(&[(4, ended(200, 250))]);
    left.append(right);
}
