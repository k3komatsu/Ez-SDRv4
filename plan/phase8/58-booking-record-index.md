# 58 — #146: an index for the booking record

Accepted (owner, 2026-12-13: direction (b), one augmented treap over chains and ended regions keyed by start) and implemented as #146 ([dispositions](reviews/i146-dispositions.md)). This is the step-0 design as revised twice, with dated lines added during implementation. As built, read these over it where they differ: the skip reached the record at B3a and B3b's tests moved there, so there was no B3b (test plan §5–§6); the walk keeps a one-slot window (the second slot was equivalent under J4 and `CLOSE_GAP`); a late finite abandon moves up to P points in one call but, at rising ends, each point at most once over a chain's life, and a placement across short gaps costs about (STEPS + log n)/(STEPS + 1) visits per crossed head (Θ(log n)/STEPS, nearly flat: 4.7 at 2 000, 5.7 at 20 000) — both named in §3.7. The differential against #147 A's record (`staging/old.rs`, `shadow`) checked every step and was removed at landing. Paths to review files named below are in the step's record directory outside the repository.


Draft by Opus (step 0, read-only), 2026-12-13.
- **Revision 1**, the same day: after Fable's, Astra's and Neon's design reviews (§8).
- **Revision 2**, 2026-12-14: after Sol's and Neon's plan reviews. The orchestrator's six points are settled in §3.2–§3.5 and §4, and listed in §9. Every finding's disposition is in `plan-dispositions.md`.

The owner settled direction (b) with B1/B2/B3 (owner-decisions.md).

- **Tree read:** `~/local_work/Ez-SDRv4`, `work/i146b` at fbd42a73; line numbers as of that commit.
- **Tags:** **[V]** read at path:line; **[M]** measured, in the record cited; **[I]** inferred.

## 0. Recommendation

**The index.** One treap holds chains and ended regions, keyed by their (unique) start, with priorities from a per-record random seed (§3.2; a join-based AVL tree is the alternative). Each node carries aggregates recomputed from its children: `max_front`, `max_join_end` (an `Option`), `first_key`, `last_front`, `adj`, `has_chain` and `max_ended_front`.

**Placement.** `first_free` and `place` walk the keys in order from one seek and never go back. Each advance (a hop's fold, or `place`'s overlap phase) steps at most `STEPS` = 32 keys, then seeks in O(log n). The first hop is exact. After `STEPS` hops that each land on the next key, one descent skips the rest of the adjacent stretch, stopping below the Stop's start when that lies above k. The first open join comes from one descent that reads `join_by` only below the last key tested. §3.4 proves both shortcuts exact.

**Pieces and order.** Joined pieces become a `VecDeque` behind a counting newtype, with an undo record instead of the rollback clone. The fold reads only the trailing pieces that can still raise the front, and `end_finite` moves the front part. Equality, `Debug`, `full_view` and `chain_ends` keep arrival order by rank.

**Named, not fixed (§3.7):** the fold's trailing long pieces (about 92 at 200 MS/s); a halt's short-headed chains' pieces and floor-held regions; an abandon's later ended regions; isolated heads and short gaps, O(1) each.

**Size [I]:** about 380 lines of index module (reusing the `work/i146` skeleton) and 270 changed in `Record`.

**Staging:** B1 the pieces on today's `Vec` record, and J4 in `check()`; B2 the index alone, with a model test; B3a the record on the index, exact hops with the bounded advance; B3b the skip. B0's oracle judges each.

## 1. Workload

### 1.1 Calls and locks [V]

| Shape | Per event: calls (site) |
|---|---|
| Reactor, untimed | Receipt: `prune`, `place_untimed`, `accept` (UHD control.rs:769, 773, 830; Mock lib.rs:2197, 2213, 2291). Late head: `move_untimed` (tx.rs:1345). Each burst close: `continuation_open` + `close` (tx.rs:600-602). Each turn: `advance` + `take_settled` (tx.rs:487-498). |
| Timed, booked ahead; a stream is one chain of P pieces | Receipt: `prune`, `region_move`, `accept`. Late head: `move_start` (tx.rs:1365); if refused, `drop_piece` (staging.rs:1269-1279). |
| Repeat with switches | `switch`; the turn's `advance` → `apply`. |
| Stops | `stop_played` → `halt_played` (control.rs:583, lib.rs:1495, core.rs:455, replay/tx.rs:600); the owner's abandon (tx.rs:1242 → staging.rs:1807). Then receipts over many ended regions (W6). |

**Locks.** Every UHD call above runs under the streams lock: receipts (control.rs:699), turns (tx.rs:487) and dispatch moves (tx.rs:1313-1365). The Mock runs its calls on its own thread.

**Scale.** n is unbounded: RM-41 charges only generated bookings, about 10^6 (design/07:421). At 200 MS/s [I], the 10 ms in-flight window holds about 45 000 packed 40-sample bursts, and the closed-short gap g is 3000 samples (15 at 1 MS/s).

### 1.2 Measured [M]

Source: `2026-12-12-n55b/opus-b1fix-recheck.md:38-42`, a release build, before #147 A.

| Record | Call | Time |
|---|---|---|
| 200 000 separate chains | `accept` + `prune` | 258 µs per receipt (`prune` alone 165 µs) |
| 200 000 separate chains | `move_untimed` | 5.8 ms, when it still cloned every chain |
| 200 000 pieces in one chain | `accept` + `prune` / `prune` | 32 µs / 43 µs |
| Packed chains | `place_untimed` from the first chain | 15 / 67 / 269 ms at 5k / 10k / 20k |

### 1.3 Cost today [I, from the V lines]

**Per call:**
- a hop: O(n), plus the handed term's O(n·m) (1992);
- `accept`: O(n·m) (`early`, 1453);
- `continuation_open`: O(n·P);
- `move_head`: O(n + P), with a clone (1889);
- `prune`: touches every chain, ended region and piece.

**Quadratic over a Run:**
- **Q1:** packed placement, a wide burst over a packed run, and late-head cascades (W2, W8);
- **Q2:** linear receipts (W1, W6);
- **Q3:** the handed term's n·m (W5);
- **Q4:** prune thinning every piece (W7);
- **Q5:** a late cascade over a P-piece chain, and the same through `end_finite` (W7, Fable M1).

### 1.4 Targets

Under the UHD lock, per call: O(log n) index visits, plus at most `STEPS` steps and one O(log n) seek per hop or overlap phase. Nothing depends on the rate except the fold (§3.7).

`prune` costs O(log n) per region removed, amortised, plus the regions holding `now_k`.

In numbers [I]: at most about 300 visits per call at n = 200 000 for W1, W2, W5, W6, W8 and W9, about 10 µs in release. The probe confirms this; it is not a gate.

### 1.5 The probe (the implementer runs it)

An `#[ignore]` release test under `old-record`, built outside the tree.
- **Settings:** gaps 15 and 3000, n ∈ {2 000, 20 000, 200 000}, and 10^6 for W1, W2 and W4. Gap, n and k vary independently (Astra).
- **Output:** for each setting, the median time over 100 calls on `staging/old.rs` and on the new record, plus the new record's visits (§5). It goes into the step record.

| # | Build | Calls measured |
|---|---|---|
| W1 | n separate 40-sample chains, 1 000 samples apart | 1 000 receipts; 100 late-head `move_untimed` / `move_start` |
| W2 | n packed chains, 40-sample (join) and 20-sample (short) | `place_untimed` from the first chain and from the run's end; a 1 000-head `move_untimed` cascade |
| W3 | W2 plus one head drop leaving a short piece, or one `end_finite` | `place_untimed` from the front |
| W4 | k 40-sample timed heads one free sample apart, then n chains; also k = n (W1 plus one burst that fits no gap) | one untimed 100-sample burst placed from the front: the closing comment's number |
| W5 | n packed join chains | receipts with `join_by` cut mid-record, and with horizon `MAX` |
| W6 | n chains, then one Stop near the **end**, leaving Θ(n) ended regions (Astra, Neon M4); one `abandon`; an abandon below n later live chains (Neon M6c) | 1 000 receipts, placements and moves; then 100 Stops with no receipt between, each at or after the last |
| W7 | one chain of P = n joined 40-sample pieces | joining receipts; a `move_start` (refused) + `drop_piece` cascade; an `end_finite` cascade; a halt with a long head and with a short one (Neon M6a) |
| W8 | n packed 40-sample heads from B, beyond the horizon (Sol M2) | one untimed burst from B − 1 of 44n + 100 samples (it lands at B + 44n), and one of 22n |
| W9 | a Stop region, then n packed chains after it (Neon M2b) | a placement from the run's front |

## 2. Alternatives

`check()` asserts unique starts, disjoint chain payloads, no capped chain and non-empty regions [V 2022-2037].

**(a) Runs over the union of regions** (design 56 §7 option 1): rejected on exactness, since today's hops can land on an on-time join end that the union covers.
- **Example:** a 3020-sample join chain with `end_finite` at s+20, at gap 3000. Today's hop lands at s+3020 (1509, 255-266); the union's lands at s+3024.
- **Neon's witness:** `arm(3000)`, `accept(100,40)`, `accept(140,10)`, `accept(3100,50)`, `drop_piece(100,40)`. Then `first_free(140, true, 0, ON_TIME, MIN)` is 3150 today and 3154 under runs.
- **The overhang bound `D`** also fails unarmed (1509) and on re-arm.

**(b) One augmented treap over chains and ended regions** (recommended; settled by the owner).
- **Invariants:** the asserted ones, plus:
  - **I1:** no region starts strictly inside a chain's payload;
  - **J4:** a live chain with `join` holds no key in `(start, front)` (§3.4);
  - `join_by` is non-decreasing (1297).
- **Costs:** lookups, max-front questions, the first open join and the stretch skip are logarithmic; `prune` and the walk are amortised.

**What (b) makes impossible later:** two regions at one start (the key would become `(start, seq)`); a region starting inside a live chain's payload, such as a pre-empting booking or a switch splitting a finite chain (every `pred` lookup would answer wrongly); a non-monotone join deadline (the J descent breaks); a join chain holding a key in `(start, front)` (the skip's invariant fails); a second time-dependent exception in `held_until`, or a second Stop region (neither composes with the window or the skip); "the first gap of at least L samples" in O(log n) (W4 stays O(1) per gap); freeing a join end inside a hop (design 56 §11; one more aggregate).

Arbitrary front overhang stays supported (Astra).

**(c) Exact adjacency runs on std maps with a `reach` walk** (design 56 option 3): rejected.
- **Upkeep:** a heads set, a join index and `reach`, each kept by hand at about ten sites.
- **Cost:** a max query walks about 81 regions at 200 MS/s, so cost grows with the rate.

Its skip rule survives in (b).

**(d) `BTreeMap` with a bounded neighbourhood:** rejected. Packed placement stays N hops per call (Q1); adding run heads turns it into (c).

## 3. The design

### 3.1 Principles

- **P1.** Every accelerated step is proved equal to today's step sequence.
- **P2.** Answers rest only on locally recomputed state and on invariants that `check()` asserts.
- **P3.** Under the lock, cost depends on neither n nor the rate, except where it is proportional to what the call crosses or changes, or is named in §3.7.
- **P4.** The smallest change meeting P1–P3. No observable change, `full_view()` and equality included.

### 3.2 The index

**Node.** `Entry { seq, region: Chain | Ended }`, a priority, two children, and these aggregates:

| Aggregate | Meaning | Read by |
|---|---|---|
| `max_front` | largest front | holders, `chain_front`, the handed range, the overlap phase, a seek |
| `max_join_end: Option<i64>` | largest end of a finite chain with `join`; `None` if there is none | the J descent, which then never reads `join_by` at a sentinel (Neon M3) |
| `first_key`, `last_front`, `adj` | leftmost key; rightmost entry's front; every consecutive pair has `front == next key` | the stretch descent |
| `has_chain` | the subtree holds a chain | a halt (Neon M5) |
| `max_ended_front: Option<i64>` | largest front of an ended region | `move_head`'s refusal (Neon minor 1); a halt's cut |

`adj` = `L.adj ∧ R.adj ∧ L.last_front == key ∧ front == R.first_key`, over the children that exist.

**Priorities (item 5): a treap seeded per record.**
- **Source:** a splitmix64 stream seeded per record from `RandomState`; no new dependency, about 10 lines. The skeleton's public hash of the start (`chains.rs:32-38` [V]) goes.
- **Why it holds:** users choose starts but never see priorities. Every operation is O(log n) expected, and depth above c·ln n has probability n^−Ω(c) [I].

**Testing the priorities.** A doc-hidden `reseed(seed)` on an empty record replaces only the seed (the stream is production's), so visit counts are reproducible. Two `Index::new()`s must draw different streams, and one scaling run skips `reseed` (Neon M5). B2's model test also runs degenerate priorities; shadow and Provider runs keep production seeding.

**Stack (Neon M5).** `Drop` is iterative, a loop over a stack of boxes. Split and merge recurse only to the tree's depth, which B2.2 bounds at n = 512 and 2 000 before it builds a large tree. So a degenerate-priority mutant fails by assertion, not by a signal (`ERROR`, mutate.py:42-45).

**Alternative: a join-based AVL tree:** worst-case height 1.44·log2 n and deterministic visits, for about 60 more lines and balance mutants that only `check()` and the visit bounds see.

**Mutation API.** Only `insert`, `remove`, `update(key, f)` (which re-pulls the path), `split` and `merge`. A start that changes is a remove plus an insert with the same `seq`.

**I1 asserts (Fable m10).** `insert`, and an `update` that lengthens a chain, `debug_assert` I1.

**Equality, `Debug`, views (item 3).** `PartialEq` compares chains and ended regions each in `seq` order, by rank, never raw `seq`s, priorities or shape. `Debug`, `full_view` and `chain_ends` list both in `seq` order, as today's Vecs do (Fable m8). Each costs O(n log n), read only by tests and the shadow [I].

### 3.3 Point and max-front queries

**Point lookups** use `pred(x)`, the largest key below x, under I1:
- **`joinable(s)` and `close(e)`:** the chain at `pred`, with `join` and `end == s`.
- **`continuation_open(e)`:** either the chain at key e, with `join` and no pieces; or the chain at `pred(e)`, with `join` and either e among its points (`binary_search`) or `end == e` on time. Both alternatives need `join` (Astra minor).
- **`end_finite(e)`, and `move_head`'s joined-piece refusal:** the chain at `pred`.
- **`move_head`'s ended-region refusal:** the prefix `max_ended_front` over keys ≤ old is above old.
- **`switch` and `apply` (item 1):** the repeat is the **rightmost entry**, checked as a live chain with:
  - `end == MAX` (plus `front == MAX` in `switch`, 1666);
  - `start ≤ now_k` (`≤ b` in `apply`).

  A finite chain or an ended region fronting at `MAX` is never taken (Astra M1, Neon M1). `apply` keeps the halted-switch bypass (1855), and adds no ended region when `b == repeat.start` (1859).

**Max-front questions:**
- **`chain_front(start, front, skip)`:** the max front over keys below `front`, with `skip` split out, counted if above `start` (1964-1966).
- **J(b), the first open join among chains keyed below b** (b is `succ(start)` in `accept`; the last key below the horizon in `first_free`).
  - `open(e) := now ≤ join_by(e)` is monotone along keys.
  - **The descent:** left if the left `max_join_end` is `Some(e)` with `open(e)`; else the node; else right.
  - **Reads:** O(log n) `join_by` reads, each at a real chain end at or below b [I].
- **The monotonicity check (design 56 item 17, Sol M4).** J's descent never reads a closed end above an open one [I]: it goes left only below an open end, and right only past a closed one. So in debug builds each call wraps `join_by` and checks all its reads (J's, `c*`'s, `joinable`'s): no end read closed may lie above one read open.
- **`may_be_handed(s)`** ⇔ `s < min(horizon, J(b))`, for keys s ≤ b (1982-1984).
- **`early`** calls `segment::may_have_handed(succ(start), horizon, || J ≤ succ(start))` (Neon minor 6).
- **The handed term:** the max front over keys in `(k, min(horizon, J))`.

### 3.4 `first_free` and `place`: one walk (items 2 and 4; Rev. 2 points 1–3)

**The walk.** A cursor for one call: the skeleton's `Iter` stack [V], and the entries folded so far, kept as the largest front of all but the last, plus the last (2026-12-14: one slot, not two; J4 keeps a join chain's end from being a key, so the newest folded entry below k is the only c* candidate).

**Advance to x.** Fold the keys ≤ x one at a time, at most `STEPS` of them. If more remain, **seek** to x instead: one range max over the keys ≤ x but the last, a lookup of that one (the last key ≤ x, which may be x itself), and the iterator set at `succ(x)`, O(log n). The window depends only on which keys are folded, so a seek equals the folds it replaces.

**Window terms.** `all(k)` is the largest folded front; `holders(k)` the same without `c*`, counted only above k; `c*` the last folded entry below k when it is a chain with `join`, `end == k`, `joins` set and `now ≤ join_by(k)` (by I1, the entry just before k).

**`first_free(k0, …)`** (1526-1533):
1. **First hop, exact** (Astra M2): `t = max(holders(k0), handed(k0), Stop if it holds k0)`. J and the handed range are read once.
2. **Loop.**
   - `None` → return k; `MAX` → `None`.
   - Else `debug_assert!(t > k)`, so a non-progressing mutant fails rather than hangs (Neon M6d).
   - Then `k = t`, advance to k, and `t = max(holders(k), Stop if it holds k)`.
3. **Skip, in the loop only.**
   - **Counting:** a hop counts when t is `succ(k)`, so its fold adds one entry r. Any other hop, seek or skip resets the count. The count starts at 0 at k0, and the first hop's landing counts like any other (W-cap, W-guard and B3b.2 rely on this).
   - **Skipping:** at `STEPS` counted hops, if the Stop does not hold k (= r.start):
     - `debug_assert_eq!(all(k), r.front)` (an invariant, below);
     - `t = stretch_end(r, cap)`;
     - re-seek at t.
   - **`cap`:** the Stop's start when it lies above k, else `MAX`. A cap at a Stop below k would refuse every later stretch (Neon M2b; W9).
   - **`stretch_end(r, cap)`:** the front of the last member of r's adjacent stretch keyed below `cap`. One descent on `adj`, `first_key`, `last_front`.

**`place`** keeps its loop (1539-1549) on the same walk, with `debug_assert!(next > k)` (Neon M6d).

**The overlap phase (Sol M2).**
- **What it computes:** at the k `first_free` returns, every region keyed at or below k fronts at or below k. The one exception is `c*`, which is `joinable(k)` and which `met_front` skips (the same predicate, with `joins = len.is_some()`; 1541, 1990, 1976 [V]). So `met_front(k, front)` is exactly the max front over keys in `(k, front)`, plus the Stop's front if the Stop meets `[k, front)`.
- **How:** the phase advances to `front − 1` and takes the largest front it steps over. If it seeks, it takes the range max of the unstepped keys.
- **The walk never goes back:** every folded key lies below the next `from`.
- **The handed term is read once:** later iterations need none [I].

`region_move` and `move_untimed` reach the walk through `place`.

**Cost [I].** O(log n) to start; O(min(m, `STEPS`) + log n·[m > `STEPS`]) per advance over m keys; O(log n) per skip. So a call costs O(log n + Σ min(m_p, `STEPS` + log n)) over its hops, overlap phases and stretches: W8's burst is one phase of `STEPS` steps plus one seek; W4's isolated heads are O(1) per gap, a few million steps at k = n = 10^6, where per-hop descents would take about 10^7 (Fable m9). `STEPS` sets only the cost. **Size:** about 70 lines.

**Proofs [I, sketches].**
- **Handed term empty after the first hop.** The first target is at least every handed front, and each handed front lies above its key.
- **Holders from the window.** Today's first term (1989-1991) is the max front with `start ≤ k < front`, minus `c*`. Any folded entry fronting above k holds k. `c*` is unique, and is the entry before k (I1).
- **J4: a live chain with `join` holds no key in `(start, front)`.** It says nothing of the front: a move with a `len` other than the head's keeps `join` and takes the front of that `len` (1890-1904; D's wild moves do this).
  - **Kept by every operation:** `accept`, a join and a move refuse any region meeting `[start, front)`, and a move keeps `join` only on a single-piece head; `end_finite`'s `rest` keeps the old end and front; `remove_head` keeps the front or clears `join` (255-266); halts, `apply` and prunes only remove chains or add chains without `join`.
  - **Asserted:** `check()` asserts J4 from B1.0, beside today's `front ≥ end + 3` (2030), so D checks it on today's record first.
- **The guard is an invariant (Neon M1).** On a counted hop from k to r = succ(k), every folded front above k is one of two kinds:
  - a holder's front, which is at most t = r.start < r.front;
  - `c*(k)`'s front, which is at most r.start by J4, since r.start is a key above `c*`'s start.

  So `all(r.start) = r.front`. The guard needs only J4; the skip's step below needs only `front ≥ end + 3`.
- **Why only `succ(k)` counts.** A landing on a later key can fold an overhang. If it counted, the skip would be wrong exactly when the overhang's front lands on an open join end in the stretch (test plan B3b.2: exact 3150, skipped 3154).
- **The skip.** Take members r_0 = r, …, r_M, with `s_{m+1} = f_m`. Claim: the unexcluded max front over keys ≤ s_m is f_m.
  - **Base:** the guard.
  - **Step:** `s_{m+1}` is the only key in `(s_m, s_{m+1}]`, and `f_{m+1} > f_m`. No exclusion applies at `s_{m+1}`, since r_m ends by `f_m − 3`.
  - **So:** today's hop from each s_m is f_m, unless the Stop holds s_m. The cap keeps every skipped s_m below the Stop's start, and the hop at the landing point is exact.
- **Join ends inside a hop** are skipped, as today (design 56 §11 is a separate decision).

### 3.5 Mutations

- **`accept`:** its first statement is `debug_assert!(len >= 1)`, ahead of `predicted_front`, which refuses a zero length when unarmed (1452). A new chain is an `insert` with a fresh `seq`; a join is an `update` (`push_back`).
- **`prune`:** advance, then remove each entry keyed below `now_k` that fronts at or below `now_k`. On the chains left there, pop joined points from the front while more than one remains and the first is ≤ `now_k` (1596's `retain`).
  - **Cost:** O(log n + removed·log n + entries holding `now_k` + points popped).
  - One receipt after a long pause pays for every region it retires (Astra).
- **`halt_at` (Neon M5, M6; Astra):**
  - **Chains:** found by `has_chain`. A chain that starts before t becomes an ended region in place, keeping its key and taking a fresh `seq` in chain-`seq` order. The rest leave.
  - **Ended regions:** those fronting above `stop` are found by `max_ended_front`. Each takes `min(front, max(stop, floor))`, and leaves when its front falls to its start (1643).
  - **`own_fronts`** is read for short heads only (1639 reads it for every chain, but uses it only there). The cut reads the chains keyed in `[t, stop)`.
  - **Bound:**
    - O(log n) per chain, since each is ended or cancelled;
    - O(log n) per ended region fronting above `stop`. Each such region is shortened or removed, unless a short head's floor holds it. While Stops do not go back, every floor-held region holds `stop`, so they number at most the overhang nesting there. After a Stop below an earlier one (D's wild sequences), regions keyed at or after `stop` with a floor above it also keep their fronts, and each such halt reads them again;
    - each short-headed chain's pieces, once in the chain's life, since it leaves.
- **`abandon`:** split at `stop`, run `halt_at` on the left part, then merge.
  - **Later chains** keep their `seq`s: the halt leaves no chain before them.
  - **`later_ended`**, found by `max_ended_front` so that later chains are not walked, take fresh `seq`s after the new ended regions, in their prior `seq` order (1817, 1826): O(|later_ended|·log n), named.
  - **Bound:** O(log n) plus its halt, whatever the number of later chains (Neon M6c).
- **`apply`:** remove the rightmost repeat; insert `[start, b)` when start < b; insert the new repeat.
- **`move_head`:** an in-place `remove_head` records an undo (old start, front, `join`, popped points). A chain removed whole moves into the undo, pieces included (Fable m7). The rollback re-inserts the chain with its `seq`, or applies the undo.
- **`end_finite` (Fable M1):** the points below e are popped from the deque's front (no binary search) and pushed to the found chain. The deque itself goes to `rest`, inserted with a fresh `seq`. Each point moves at most once [I].

### 3.6 Joined pieces (B1; item 6)

**`Chain.joined` becomes `Points`, a newtype over `VecDeque<i64>`.**
- `remove_head` and `prune` pop from the front.
- `continuation_open` uses `binary_search`.
- `full_view` maps it to a `Vec`, and `Debug` prints a list.
- Every method that touches elements counts them, clone, retain and split included. So no copy or scan escapes the counters.

**The fold** (`left_without_head`, 255-266) reads the pieces backwards from the last, keeping the largest representable front. It stops at whichever comes first:
1. **The first short piece (≤ 32 samples) with a representable front.** Every piece is at least 1 sample long, so the padded ends `s + max(len, 4)` strictly increase along a chain, and this front is the largest short one.
2. **A piece with `end + B ≤ best`**, computed in i128. Here `B = g + PACKETS.min_first_send − 1`, or 4 when the record is unarmed (Fable m4). No earlier piece can front above `best`, and the sum cannot wrap (Astra M6b).

**What it reads:** at most ⌈g/33⌉ + 1 long pieces per head drop (2 at 1 MS/s, about 92 at 200 MS/s); near `MAX`, also short pieces whose front overflows. It is exact on any partition of the pieces.

**The rate dependence is named, not removed (item 6).** Astra's ordered deque of padded ends would make the read O(1). But it needs upkeep at five sites, each of which could fall out of sync with only `check()` to notice, and it would save at most about 92 contiguous reads per head drop.

### 3.7 What stays linear, named (for #146's closing comment; not in KL)

- **The walk:** O(1) per key for each hop or overlap phase crossing few keys (isolated heads, short gaps). *(2026-12-14, Astra code-review M2, accepted as named: a burst that crosses isolated heads one free sample apart pays `STEPS` steps and one O(log n) seek per `STEPS + 1` heads crossed, that is (`STEPS` + log n)/(`STEPS` + 1) visits per head; W4 with a 1 440-sample burst over heads `1000 + 45i` pins it nearly flat: 4.66 visits per head at 2 000 and 5.68 at 20 000, each under 8 and within 2×; it grows as log n/STEPS, not with k.)* At W4 with k = n = 10^6, a few million steps in one receipt [I].
- **The fold:** ⌈g/33⌉ + 1 pieces per head drop.
- **A finite abandon late in a long joined chain** *(2026-12-14, Astra code-review M1, accepted as named)*: one call can move O(P) points to the front part (`end_finite`'s `move_below`); at rising abandon ends (the Providers' order) each point moves at most once over the chain's life, so the cost is amortised O(1) per point; falling ends could move a point again (not a Provider sequence). Pinned by a test that abandons late in a P-piece chain and asserts `moves <= P` across the chain's life, and a late-split case in B1.5.
- **A halt:** O(log n) per chain and per ended region it shortens or removes, plus the regions a short head's floor holds above `stop`. Each short-headed chain's pieces are read once in its life.
- **An abandon:** |later_ended|·log n.
- **`prune`:** O(log n) per region, amortised. One receipt after a pause pays for all it retires. *(2026-12-14, Opus B3a m6: the cost is O(h·log n) for the h entries that hold `now_k` — each pays a `get` and an `update` to pop its points — plus O(log n) per region removed; W6 receipts pin it.)*
- **Equality, `Debug`, `full_view`, `chain_ends`:** O(n log n), tests only.
- **Allocation:** one `Box` per region under the lock (Neon). An arena later changes no algorithm.

### 3.8 Staging, risk and mutation rows

**Sub-steps.**
- **B1,** on today's `Vec` record: the `Points` deque, the undo, the fold rule, `end_finite`'s front-part move, and `len ≥ 1`. B1.0 adds J4 to `check()`. Fixes Q5; Q4 drops to O(n + popped).
- **B2:** the index module alone, with the walk, the seek, the descents and the model test.
- **B3a:** the record on the index. It has exact hops with the bounded advance and `STEPS`, the overlap phase, the J descent, the mutations, and rank equality. Fixes Q2, Q3, Q4, W4 and W8.
- **B3b:** the skip and the cap. Fixes Q1, and a B3b failure points at the skip alone (Fable M3).

**Risk.** B is risky: it rewrites what decides refusals, under the streams lock. Its test plan has had its Sol + Neon review; Rev. 2 answers it.

**Mutation rows.**
- **Existing:** 155 of `staging.rs`'s 324 rows are in `impl Chain` and `impl Record` [V]. Each row whose code is rewritten is re-anchored with the same fault.
- **New:** 57 rows (test plan §9.2), each with a default-feature killer.
- **Cost-only:** rows on `STEPS` and on the seed's derivation change cost only. The visit bounds kill the gross ones; the rest are recorded as equivalent.

## 4. Checks against promises

**Rules:**
- **RM-15, RM-16** [V design/07:173, :190]: no new text. Every answer is unchanged, the B0 oracle judges them, and their `*Test:*` lines stay green.
- **RM-40:** Replay calls only `stop_played`, `drop_piece` and `move_start` (replay/tx.rs:600, 604, 866) [V].
- **RM-41** [V :421]: the ledger is untouched. Memory per booking stays inside the 1 KiB charge [I].
- **EA-16, KL, UX:** no refusal, text, Python API or Ceiling changes.
- **Locks:** every call keeps its scope; only the hold time shrinks.

**Relied on:**
- unique starts, disjoint payloads, I1 and J4 (asserted);
- `len ≥ 1` (a `debug_assert`);
- `join_by` total and non-decreasing at every sample the record passes it (Neon M7, verified).

**Where `join_by` is read.** Today and after B alike, the record reads it at three kinds of sample:
- ends of join chains below the hand-over horizon. Today's handed term tests `start < horizon` before its closure (segment.rs:209); B's J reads ends at or below a key below the horizon;
- a candidate equal to a join chain's end: the hop exclusion and `joinable`;
- `continuation_open`'s e: the owner's close (tx.rs:602).

**The Mock** is total (lib.rs:2178). It refuses an unrepresentable start or end at receipt (lib.rs:2270) and has no dispatch move [V].

**The UHD** [V]: its `join_by` panics past the clock (`instant`, core.rs:254-255, 1054-1056), and its receipt refuses such ends (control.rs:803-808), but its dispatch moves do not: `move_untimed` from `bound` and `move_start` at `bound` book `start + len` with no `try_instant` (tx.rs:1336-1366). A late head whose moved end passes the clock's last sample panics at the close, and earlier in the send loop's `clock.instant(next)` (tx.rs:531-792). It is reachable only when the device time base lies within one dispatch lateness of the end of the root-tick range [I].

**Not B's hazard.** B adds no read past the horizon and removes neither of the other two, so this hazard is today's. Its fix lies outside B: both moves should refuse a start whose end has no instant, with the receipt's overflow text (§7).

## 5. Test approach

**The judge is B0's oracle:** `staging/old.rs`, the shadow, the differential seeds, and the `shadow` runs of the Mock, UHD and acceptance suites. It stays through the final review and the gate.

**B0 follow-ups, in B1's first commit:**
- `Some(40)` in every `place` probe list, large records included (shadow.rs:248-254);
- J4 in `check()`;
- Neon's recheck-3 minors;
- the near-`i64::MAX` traces (Astra M1, M6; Neon M1).

**Visits, not the clock (Sol, Neon).** `staging::visits()`, under `cfg(any(test, feature = "old-record"))`, counts at the primitives: index node reads; walk steps; every element `Points` touches, except the fold's reads, which count as fold reads; the reads of `own_fronts` and the fold; the overlap phase's steps and seeks, separately; and the entries an abandon re-sequences after its halt (`reseq`). The test's closure counts `join_by` reads.

**Scaling.** On a bare `Bookings` with `reseed`, each listed call at n = 20 000 makes at most 2× its visits at n = 2 000, in total and per call.
- **Walk workloads** are also checked at `STEPS = 1`, where no constant hides a linear term.
- **Workloads covered:** W1, W2 (each cascade move asserted past the run), and W5 to W9.
- **W4** grows with k, not n.
- **W7's fold** stays bounded at gaps 15 and 3000.

**Production seeding.** One scaling run, and B2.2's depth check, use `Index::new()` without `reseed`.

**Named tests:** the test plan lists them per sub-step, with today's literals. The existing named regressions stay on the shadow until landing, then move to `tests/staging.rs`.

**B2's model test.** Random insert, remove, update, split and merge, checked against a sorted `Vec`, on states that keep I1 and J4: pred and succ; range max with one key excluded; J; `stretch_end` with caps; the window, holders and seek; `max_ended_front`; the `has_chain` enumeration; the `seq`-order lists and rank equality; and hop sequences against a reference loop at `STEPS` 1 and 32. Tree seeds come from a logged seed, plus degenerate priorities (≤ 300 entries). Each registered mutant gets a small fixed-priority witness.

**Coverage.** B0's counters stay. New counters, each above 0: skips taken, cut by the Stop, and refused because the Stop holds k; seeks; landings on an on-time join end; J past an expired prefix; thinning on a straddler; rollbacks, in place and whole; fold stops of both kinds; halts over ended regions only.

`check()` adds BST and heap order, recomputed aggregates, unique `seq`s, I1 and J4.

## 6. UX 3-question check

Not applicable: no error text, refusal or user API changes.

## 7. Owner questions

None for B. Nothing user-visible changes, and no Ceiling moves.

**For the orchestrator:**
- B is risky. The §3.7 costs go into #146's closing comment, and `old.rs` and the shadow go after B3b.
- **Found outside B (point 5):** the UHD dispatch moves can book an end the clock cannot represent, which panics today. I recommend a separate issue. Its fix adds a refusal at dispatch, and how that refusal reads is the owner's call.

**Not checked:** I ran nothing. Costs and sizes are inferred, and the proofs are sketches. J4's preservation is argued from the code, and is first tested when B1.0's `check()` runs under D.

## 8. Revision 1: dispositions of the design reviews

Fable, Astra and Neon made 19 findings, all adopted except Astra's deque for the fold (11): 1 the repeat is the rightmost entry (§3.3); 2 the first hop is exact; 3 the skip stops below the Stop's start; 4 equality by rank, in arrival order (§3.2); 5 the walk replaces per-hop descents for W4 (§3.4); 6 random-seed priorities, decided by the orchestrator; 7 `max_join_end` is an `Option`; 8 halts use descents, no rebuild (§3.5); 9 `end_finite` moves the front part (B1); 10 B3 split into B3a and B3b; 11 the fold's rate dependence named, with a tighter stop (§3.6); 12 i128, `B = g + 3`, `len ≥ 1`; 13 a whole head into the undo, with a prefix `max_ended_front`; 14 `continuation_open` needs `join` on both alternatives, prune latency named; 15 J reads only below the last key, plus the monotonicity check; 16 `abandon` listed, `early` keeps `may_have_handed`; 17 I1 a `debug_assert`; 18 B0 follow-ups, counters, the model test (§5); 19 one `Box` per node named, and §2(b) lists what becomes impossible later.

## 9. Revision 2: changes after the plan reviews

| # | Point (source) | Change |
|---|---|---|
| R2-1 | A wide burst folds a packed run under the lock (Sol M2) | Bounded advance; the overlap phase is an exact range max over `(k, front)` (§3.4); W8; in B3a. |
| R2-2 | A cap at a Stop below k (Neon M2b) | The cap stays "above k only" (§3.4); W9 and a row pin it. |
| R2-3 | The skip guard is unreachable (Neon M1) | J4 is proved and asserted. Only `succ(k)` landings count, and the guard becomes a `debug_assert`. `skips_refused` and the draft plan's two guard rows go (§3.4). |
| R2-4 | Bounds for halt, `own_fronts` and abandon (Neon M6) | Stated (§3.5) and counted (W6, W7). Progress asserts are added in both loops. |
| R2-5 | UHD dispatch representability (Neon M7) | Verified; this is today's hazard and outside B. A separate issue is recommended (§4, §7). |
| R2-6 | Stack depth and seeding (Neon M5) | Iterative `Drop`, small-n depth checks first, and a default-seed test (§3.2). |
| R2-7 | The monotonicity check is blind on J alone (Sol M4) | It now covers all of a call's reads (§3.3). |
| R2-8 | The counters can be bypassed (Sol, Neon) | Counting moves into the primitives (`Points`). Per-call maxima are checked, and `STEPS = 1` ratios (§3.6, §5). |
| R2-9 | Plan re-check (Opus M1, Neon M1, M2, minors) | J4 loses its front clause; the first hop's landing counts; wording of the seek, `later_ended` order, floor-held regions, `accept`'s assert, `end_finite`'s pops and two counters (§2, §3.4, §3.5, §5). |

