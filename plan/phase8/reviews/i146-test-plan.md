# #146 (= #147 step B): test plan (AGENTS §9 step 2), Revision 1

Revision 1, 2026-12-14, answers Sol's and Neon's plan reviews (both FAIL), with the re-check's final text fixes. Dispositions: `plan-dispositions.md`; design: `design.md` Rev. 2. Tree `~/local_work/Ez-SDRv4`, `work/i146b` at fbd42a73 (B0 final). Read-only; nothing was run. **[V]** read at the line, or counted by a script over `mutations.json`; **[I]** inferred.

**Names:** `S` = `crates/ezsdr-radio/src/staging.rs`; `X` = the index module `staging/index.rs`; `D` = `tests/record_differential.rs`; `T`, `E` = `tests/staging.rs`, `tests/ended.rs`; `U` = `#[cfg(test)]` units in `staging/`; `M` = `i64::MAX`; `A(s,l)` = `accept(s, Some(l), 0, ON_TIME, MIN, input)`; `d(s)` = `drop_piece(s, Some(40))`; `halt(t,stop)` = `halt_played(t, stop, M)` (S:1612); `S1` = the `STEPS = 1` override; `#NN` = row `I146-NN` (§9.2). Rows are numbered afresh; the draft's numbers were never registered.

**Failing-first** (run before plants and gates; reading cannot settle these): W-cap, W-guard and B3b.2 on the B2/B3b walk, pinning that the first hop's landing counts (design §3.4; #57); the first runs of B1.5 and B1.7; the constants of B1.5, W4, W5, W6 and W8, each reporting its maximum before it gates; D's time at `STEPS = 1` and `--features shadow` at fbd42a73 (§7); every **[I]** literal, confirmed on `old.rs`.

## 0. Premises
- No existing row is killed by D or anchored in `old.rs`/`shadow.rs` [V], so landing strips no registered killer. 155 of `S`'s 324 rows sit in `impl Chain`/`impl Record` [V], killed by `staging` 92, `booked_bytes` 25, `ended` 21, UHD `lib` 12, `mock_radio` 3, `mock_channel` 2; B0's reach was 173/173 by D alone.
- Named tests assert today's answer, computed by the implementer on `old.rs`; the shadow checks each until landing, and the literal outlives it.

## 1. Where tests live; counting

**`Visits`** (thread-local, `cfg(any(test, feature = "old-record"))`) counts at the primitives (Sol, Neon Q2): `nodes` (node reads through the index's one accessor: descents, iterator steps, seeks, enumerations), `steps` (walk steps), `overlap` (the overlap phase's steps and seek nodes), `points` (every element the `Points` newtype touches: iteration, clone, retain, split, pop, push, binary-search probes; the fold's reads count only in `folds`), `own` and `folds` (`own_fronts` and fold reads), `moves` (points `end_finite` pushes to the front part), `reseq` (entries an abandon re-sequences after its halt; Opus m1). Events: the Coverage list (§5), skips taken, capped, and refused because the Stop holds k, and seeks. The test's closure counts `join_by` reads. `STEPS` (thread-local, default 32) has the same `cfg`. **Every scaling bound applies to the total and to the largest single call.**

**Where:** T/E hold answer-only named tests, run plain and under `shadow`; U holds cost, event and `should_panic` tests (the last `#[cfg(debug_assertions)]`) on a bare `Record`, `reseed(1)` unless stated; X holds the model test and witnesses. `full_view()`, `View`, `ChainView`, `SwitchView` are ungated at B3a (doc-hidden like `view()`; Neon m7). **Every new row's killer** is a default-feature test in U, X, T or E, never D.

## 2. Discipline
- Visit counts, never times (`mech:wall-clock-test-oracle`); generators seeded, seed printed.
- Progress `debug_assert`s in both loops and B2.2's small-n depth check make non-progress and degenerate depth ordinary failures, not `ERROR` (hang or signal: mutate.py:42-45, 129).
- Plants live only in `/tmp/ezsdr-plant-<step>` (and its sim02 copy); the implementer reports each plant's catching test and assert line, then deletes the copy.

## 3. B1: pieces, on today's `Vec` record

**B1.0, the first commit:**
- **Neon recheck-3 minors:** (m1) when `exhaustive`, `Shadow::after()` runs `check()` and the `full_view()` compare on every call; `probing()` clears `printed`, and D:974-976 asserts the clone was probed; (m2) `fingerprint()`'s size counts regions (old.rs:927); (m3) a Coverage count, taken at the check on a record then holding ≥ 1 000 regions, shows the tail Stop-gap check ran in ≥ 2 of the 4 large tests (Sol); (m4) the comments at shadow.rs:164 and old.rs:912.
- **`Some(40)` in every `placed` list** of `Shadow::probe` (shadow.rs:248-254), large records included, under each deadline form and at horizon `M` (Neon M7, Sol).
- **J4 in `check()`:** a live chain with `join` holds no key in `(start, front)`; nothing about its front, since D's wild moves keep `join` with a mismatched `len` (S:1890-1904). D then runs it on every call (design §3.4).

| # | Test (where) | Sequence → assertion | Fails on |
|---|---|---|---|
| B1.1 | `rm_15_a_head_drop_keeps_the_largest_piece_front_near_the_last_sample` (T) | `arm(100)`, `A(M−144,40)`, `A(M−104,4)`, `A(M−100,1)`, `d(M−144)` → `view()` has `(M−104, M)` [I] | stop 1 without representability (#01); the bound in i64 (#02) |
| B1.2 | `rm_15_a_one_sample_piece_before_a_long_one_keeps_its_front` (T) | `arm(3000)`, `A(0,40)`, `A(40,1)`, `A(41,2998)`, `d(0)` → `(40, 3044)` [I] | `B` one short (#03) |
| B1.3 | `rm_16_a_join_point_at_the_receipt_is_dropped` (T) | `A(0,40)`, `A(40,40)`, `A(80,40)`; `continuation_open(40)` true; `prune(40)` → `(40)` false, `(80)` true | popping `< now_k` only (#06) |
| B1.4 | `rm_15_a_refused_move_of_a_head_with_pieces_changes_nothing` (T) | (a) chain `[0,120)` with points 40, 80, a chain at 200; refused `move_start(0, 210, None)`, and with `Some(40)` → `==` the clone. (b) (Neon m3) `arm(3000)`, `A(0,40)`, `A(40,10)`, `A(50,40)`; refused `move_start(0, 100, Some(40))`, whose `remove_head` raised the front to 3050 [V S:1926-1930, 255-266] → `==` the clone (front 94) | the undo leaving popped points (#07) or the raised front (#08); a whole chain not re-inserted (#09) |
| B1.5 | `end_finite_cascade_moves_each_point_once` (U) | `arm(15)`; one chain of P ∈ {2 000, 20 000} 40-sample pieces; `end_finite` at every second of the first 2 000 piece ends, in order, popping from the front (no binary search) → `moves ≤ 1 000`; per call `points ≤ 4 +` its moves and `folds ≤ 2`; ≤ 2× across P | moving the back part (#11) |
| B1.6 | `a_late_cascade_reads_few_pieces` (U; W7) | g ∈ {15, 3000}; 1 000 × (refused `move_start` + `drop_piece`) → `folds` per drop ≤ ⌈g/33⌉+1 (2; 92). Then 1 000 joining receipts, `now_k` rising, on a **second, open** chain (the drops closed the first, S:261). ≤ 2× across P, total and per call | stop 2 removed (#04) |
| B1.7 | `a_zero_length_booking_trips_the_check` (U, `should_panic`) | on an unarmed record, `accept(0, Some(0), …)` → panics: the assert is `accept`'s first statement, ahead of `predicted_front`'s refusal (S:1452) | the `len ≥ 1` assert removed (#13) |
| B1.8 | E:692 `rm_15_a_drop_after_a_prune_keeps_the_pieces_the_prune_thinned`, extended (Sol M1) | after its trace: `first_free(&b, 150) == Some(154)`, `at(&b, 150, 50) == Err(Booking)` [I: the survivor `[50,150)` keeps point 100, front 154, no `join`] | `remove_head` popping the first point unconditionally (#12: `join` survives, so both are free) |

**B1.2 is the edge:** `B = g + 3` is tight for a 1-sample piece (`s+4+g = e+3+g`). Unarmed, `B = 4` meets the long front `e+4`, and short pieces have no front [V S:255-266, segment.rs:195].

**Plants:** (B1-a) thinning keeps a point at `now_k` → D, B1.3; (B1-b) the undo drops popped points → D, B1.4; (B1-c) `B` one short → B1.2; (B1-d) `end_finite` gives `e` to the head → `n99_p2`/`p3`, D; (B1-e) a refused `accept` pops a point → D; (B1-f) an unconditional pop in `remove_head` → B1.8.

## 4. B2: the index alone (`X`; unused by the record)

`#[allow(dead_code)]` sits on `mod index` and is removed at B3a (Neon m5).

- **2026-12-14 (Opus B2 m4, accepted by both re-checks):** B2.1 runs 200 seeds x 1 000 ops at 100 to 200 entries (plus 24 x 250 at 30 entries with constant and rising priorities, 8 x 700 entries x 60 ops, 4 x 5 000 entries x 12 ops with probes every second op), 55 s in debug, not 200 x 2 000 at about 300. The plan's size measured 214 s (the reference is O(n) per op), which breaks the time bound that eight mutation rows filtering this test need. The edge coverage the size was meant to buy is asserted directly (`hits` and `layouts` each above 20).

**B2.1 `index_answers_as_a_sorted_vec`** checks the index against a sorted `Vec<(key, Entry)>` that answers by scans.
- **Operations (random):** insert, remove, update (lengthening too), a start change (remove + insert, same `seq`), split + merge, on states keeping I1 and J4. Priorities seeded with `reseed`, all equal, or increasing (the last two ≤ 300 entries).
- **After every operation:** `check()` (BST and heap order, aggregates recomputed, unique `seq`s, I1, J4), and every query at keys, fronts ±1, `MIN`, `MIN+1`, `M−1`, `M`: `pred`/`succ`; range max with one key excluded; J(b) with `open(e) ⇔ e ≥ θ`; `stretch_end` with assorted caps; prefix `max_ended_front`; the `has_chain` enumeration; `seq`-order lists; rank equality.
- **Hop sequences:** a reference loop transcribed from `held_until` (S:1988, the handed term on every hop) and `place` (S:1539-1549), against the walk, over random `k0`, `joins`, θ, horizon and Stop, at `STEPS` ∈ {1, 32}.
- **Size:** 200 seeds × 2 000 operations (~300 entries), plus 4 runs to 5 000 entries with sampled probes; ≤ 30 s in debug [I]. Failures print seed, operation, query and both answers.

**Witnesses** use fixed priorities (a `cfg(test)` hook) and literal answers; each kills a registered row (Sol):

| Witness | State → assertion | Kills |
|---|---|---|
| W-pull | per aggregate, a 2- or 3-node shape whose answer needs the dropped operand; e.g. root key 50 front 60, right child key 100 front 500 → range max 500 | #14–17, #19–21 |
| W-J | root chain key 100 end 140, left child key 10 end 50, both open → J(M) = 50 | #24 (node first: 140) |
| W-adj | root key 44 front 88, left child key 0 front 40 → `stretch_end` from 0 = 40 | #18 (88) |
| W-cap (Sol M3) | 35 join chains `[44i, 44i+40)`, front 44i+44, open; Stop `[1452, 1536)`; `first_free(0, joins, open, MIN)` at `STEPS = 32` → 1536 (an open join end). The skip at 1408 lands at 1452 (the descent's return, asserted); `skips_capped == 1` | #53 cap `M`, #54 inclusive cap (both 1540) |
| W-guard | the same, Stop `[1408, 1536)` → 1536; one Stop refusal | #52 (1540) |

**B2.2 `index_depth_is_logarithmic` (U):** keys inserted increasing, then decreasing. Max depth ≤ 6·log2 n is asserted at n = 512, then 2 000, before building 20 000 (Neon M5). Then 1 000 `pred` and range-max queries: `nodes` per query ≤ 6·log2 n, ≤ 2× across n. It runs once more on `Index::new()` without `reseed`. **`two_fresh_indexes_draw_different_priorities`:** the same 64 keys in two `Index::new()`s get different priorities.

**B2.3a, b `an_entry_inside_a_chain_s_payload_trips_i1` (U, `should_panic`):** (a) an insert inside a payload; (b) a chain lengthened over a later key.

**Plants:** (B2-a) the `max_front` pull ignores the right child → W-pull; (B2-b) J tests the node first → W-J; (B2-c) the `adj` pull drops `L.last_front == key` → W-adj; (B2-d) a constant priority → B2.2 at n = 512, by assertion with no signal, while B2.1's answers still pass.

## 5. B3a: the record on the index (exact hops, bounded advance; the skip arrives here too, see §6 of 2026-12-14)

| # | Test (where) | Sequence → assertion | Fails on |
|---|---|---|---|
| B3a.1 | `rm_15_two_histories_with_the_same_arrival_order_are_equal` (T) | `An` = `A(n,40)`: `A0,A1000` vs `A5000,A0,d(5000),A1000`; `A0,A100,d(0)` vs `A100`; `arm(15),A100,d(100),A200` vs `arm(15),A200` → `==`; `A0,A1000` vs `A1000,A0` → `!=`. (Neon m4) `A0,A100`, `move_start(0, 200, Some(40))` → chain starts `[100, 200]` [V S:1902] | equality by raw `seq` (#36), priority or shape; a moved head keeping its `seq` (#39) |
| B3a.2 | `rm_37_a_finite_chain_at_the_last_sample_is_not_the_repeat`, `rm_37_a_survivor_at_the_last_sample_leaves_the_repeat` (T) | A: `arm(3)`, `A(M−44,40)`, `switch(…, M−1, now M−40, …)` → `NoPlayingRepeat`. B: `arm(3000)`, `A(M−3050,40)`, `A(M−3010,10)`, `accept(M−1000, None, …)`, `d(M−3050)`, `switch(…, M−500, now M−900, …)` → `Ok`; after `advance`, `view()` keeps `(M−3010, M)` | the repeat found by "fronts at `M`" (#32) |
| B3a.3 | `rm_16_the_first_hop_keeps_the_handed_chain` (T) | `A(0,40)`, `A(100,40)`; `first_free(0, true, 0, EXPIRED, 101)` → `Some(144)` [I] | the handed term dropped |
| B3a.4 | `rm_16_the_hand_over_horizon_reads_only_ends_below_the_last_key` (T; Neon M3) | (a) `arm(3)`, `A(10,10)`, `A(100,40)`, `A(200,40)`; `first_free(150, true, 0, ON_TIME, 300)` → `Some(150)`, reading `join_by` only at 140. (b) `arm(3)`, `A(10,10)`, `A(200,40)`; `first_free(150, true, 0, ON_TIME, 300)` → `Some(244)`, and `accept(150, Some(10), 0, ON_TIME, 300, input)` → `Err(Handed)`, neither reading `join_by` [I] | J over keys `≤ b` (#33: a read at 240); `None` taken as open (#25) |
| B3a.5 | `rm_16_a_hop_lands_on_an_on_time_join_end_under_an_overhang` (T) | `arm(3000)`, `A(100,40)`, `A(140,10)`, `A(3100,50)`, `d(100)`; `first_free(140, true, 0, ON_TIME, MIN)` → `Some(3150)` [I] | `c*` not excluded; holders at `front ≥ k` (#34, via the progress assert) |
| B3a.6 | `rm_16_a_closed_chain_takes_no_continuation_at_its_points` (T) | `A(0,40)`, `A(40,40)`, `close(80)` → `continuation_open` false at 40 and 80 | the `pred` alternative without `join` (#41) |
| B3a.7 | `rm_16_first_free_inside_a_held_tail_moves_to_its_front` (T) | `A(0,40)`; `first_free(41, true, 0, ON_TIME, MIN)` → `Some(44)` | `c*` without `end == k` (#35) |
| B3a.8 | `rm_16_a_nest_pruned_from_its_middle_answers_as_before` (T) | a B3a.5-style overhang over three chains, pruned between two → literals at each start, start−1, front | the walk or `prune` past a pruned key |
| B3a.9 | `rm_15_a_smaller_gap_after_an_overhang_keeps_the_overhang` (T) | `arm(3000)`, an overhang, `arm(15)`, bookings and placements across it → literals | a guard assuming the current gap |
| B3a.10 | `rm_15_a_transition_aimed_at_an_ended_region_s_front_is_free` (E) | an ended region `(s, f)`; `move_start` of a head at `old = f` → moves | prefix `max_ended_front ≥ old` (#40) |
| B3a.11 | `a_join_deadline_that_goes_back_trips_the_check` (U, `should_panic`; Sol M4) | `arm(3000)`, `A(0,40)`, `A(100,40)`, `A(140,10)`, `A(3100,50)`, `d(100)`; `first_free(140, true, 0, jb, 3101)` with `jb(40) = M`, `MIN` elsewhere → panics. The only join chain keyed below b = 3100 ends at 40, so J reads 40 open in every tree shape; the hop to 3150 reads `c*` closed [I] | the check removed (#42) |
| B3a.12 | `rm_16_an_abandon_puts_the_ended_regions_after_the_new_ones` (E; Sol M4, Neon M4a) | (a) `A(300,40)`, `A(0,40)`, `halt(320,350)` → `full_view().ended` starts `[300, 0]`; `abandon(100,100,105)` → `[0, 300]`. (b) `A(300,40)`, `halt(320,350)`, `A(0,200)`, `abandon(100,100,105)` → `[(0,105), (300,344)]` [V S:1636-1641, 1816-1825] | later ended regions not re-sequenced (#37) |
| B3a.13 | `rm_16_a_halt_lists_its_ended_regions_after_earlier_ones` (E; Neon M4b) | `A(0,100)`, `accept(200, None, …)`, `switch(1, 300, 200, true, Sent)`, `advance(300)`, `halt(500,600)` → `ended == [(200,300), (0,104), (300,600)]` [I] | a halt keeping chain `seq`s (#38) |
| B3a.14 | `rm_15_a_placement_passes_every_region_its_burst_meets` (T; Neon scenario 2) | `arm(70)`, `A(100,80)`, `end_finite(110)`, `A(500,40)`; `place(50, Some(10), 0, ON_TIME, MIN)` → `Some(184)` [I: `[100,110)` fronts 180, `[110,180)` 184] | the overlap phase taking the first met front (#45: 180) |

**Scaling (§8):** W1, W2 from the end, W4 (with k = n too), W5, W6, W7 and W8 (44n + 100) meet their bounds. W2 from the front is held to ≤ 4 visits per member until B3b.

**`STEPS = 1` from here on:** D's generated sequences run at S1 (every multi-key advance seeks; from B3b they skip too); the large tests keep 32. D's budget stays 240 s (B0: 149–155 s; about +45 s [I]).

**D's Coverage:** each counter in design §5's list is above 0.

**Plants:** (B3a-a) the repeat taken as the first entry fronting at `M` → B3a.2 B; (B3a-b) J over keys `≤ b` → B3a.4 (b); (B3a-c) holders keep `c*` → T:652, B3a.5, D; (B3a-d) `prune` keeps an ended region fronting at `now_k` → E:686 (Neon m1); (B3a-e) raw-`seq` equality → B3a.1; (B3a-f) a halt keeps chain `seq`s → B3a.13; (B3a-g) no seek → W8; (B3a-h) the first met front → B3a.14.

## 6. B3b: the skip and the cap (U)

- **2026-12-14 (Opus B2 m1, decided):** the skip lives in `Index::first_free`/`place` and reaches the record at B3a, together with `STEPS` 1 and 32 in D. B3b.1(c), B3b.2 and B3b.3 move into B3a (as B3a.15 to B3a.17); B2.1 already pins skip = today's scan at S1 and S32. No switch holds the skip off. B3b keeps the scaling tests and plants of this section.
- **2026-12-14 (B3a fix round, Neon M1–M4, Opus 1–4):** D also runs at `STEPS` 1 (generated, wild and two large records) and asserts `skips`, `skips_capped`, `skips_refused`, `seeks` > 0; W6 gets its receipts, placements and moves over Θ(n) ended regions; W2 from the front, W3 and W9 land at B3a (the skip is here), at `STEPS` 32 and 1; W5 also drives `first_free` and `place` at a horizon above `MIN`; W8 holds at `STEPS` + 6·log2 n; W10 pins the point lookups (rows I146-71, 75); `Monotone` is strict (`c < o`); `Index::append` asserts key order (row 72); `Walk::handed` returns early at `b <= k0` (row 73); row 45 plants the first-met fault with `and_then`; B3a.8 and B3a.9 build the real overhang (literals recomputed under `--features shadow`, i.e. against old.rs); B3a.2 B asserts the exact regions. B3b has no tests left.

| # | Test | Sequence → assertion | Fails on |
|---|---|---|---|
| B3b.1 | `a_skip_stops_below_the_stop_region` | (a) Astra M4b: heads at 44i (i ≤ n), `halt(44n−1, 44n+10)` cancels the head at 44n → `first_free(0, …)` = 44n+10 [I]; n ∈ {2 000, 20 000}, ≤ 2×. (b) Neon M4: 20 000 packed chains from 1 000, `halt(2 080 950, 2 081 200)` → literals. (c) The cap on a `Record`: `arm(3000)`, `A(100,40)`, `A(140,10)`, `A(160,40)`, `A(3150,40)`, `d(100)` (`[140,150)` now fronts 3150, over 160), `A(52,40)`, `A(96,40)`, `abandon(158,158,163)` (Stop `[158,163)`; 160 cancelled; 3150 live) → `first_free(52, true, 0, ON_TIME, MIN) == Some(3194)` at S1 and 32; at S1 `skips_capped == 1` [V S:1626-1650, 1807-1825; I] | the skip passing the Stop. No `Record` answer depends on the cap (Neon M2a): #52–54 die in W-cap, W-guard |
| B3b.2 | `a_skip_never_follows_a_landing_past_an_overhung_member` (Neon M1) | `arm(3000)`; `A(16,40)`, `A(56,10)`, `A(100,40)`, `A(140,10)`, `A(3066,40)`, `A(3110,40)`; `d(16)`, `d(100)`; `first_free(56, true, 0, ON_TIME, MIN)` → `Some(3150)` at S1 and 32 [I] | counting a landing on any key (#51: at S1, the `debug_assert` fires at 3066; 3154 in release) |
| B3b.3 | B3a.3 and B3a.5, plus Neon m2: `A(0,40)`, `A(44,40)`, `A(200,40)`; `first_free(0, true, 0, EXPIRED, 201)` → `Some(244)` [I]; all at S1 and 32 | unchanged literals | a skip on the first hop (88) |

**Scaling:** W2 from the front and its cascade, W3, W6 from the front, W8 (22n) and W9 meet their bounds at `STEPS` 32 and at S1.

**Plants:** (B3b-a) no cap → W-cap; (B3b-b) a landing on any key counts → B3b.2; (B3b-c) a skip on the first hop → B3b.3, the report showing the skip event at hop 0 (Sol); (B3b-d) `stretch_end` one member past the cap → W-cap; (B3b-e) a cap at a Stop below k → W9.

## 7. Oracle runs

Green before review; each through `~/.cache/ezsdr-fixes/tools/simq --host sim02 python3 plan/maintenance/tools/remote/rdev.py --host sim02 -- <cmd>`, foreground, from the tree.

| Run | B1 | B2 | B3a | B3b |
|---|---|---|---|---|
| D: `cargo test -p ezsdr-radio --features old-record --test record_differential` (≤ 240 s) | ✓ | — | ✓ | ✓ |
| `cargo test -p ezsdr-radio` (U, X, T, E, …) | ✓ | ✓ | ✓ | ✓ |
| `cargo test -p ezsdr-radio --features shadow` (unverified at fbd42a73: run it there first; if red, record why and drop the row) | ✓ | — | ✓ | ✓ |
| Shadow run: `cargo test -p ezsdr-mock-radio -p ezsdr-radio-uhd -p ezsdr-acceptance --features ezsdr-radio/shadow --no-fail-fast`, `EZSDR_SHADOW_LOG` (B0: 3 523 passed, 6 min 44 s) | ✓ | — | ✓ | ✓ |
| `clippy -p ezsdr-radio --all-targets -D warnings`, plain and with `--features shadow`; `cargo fmt --all`; `rules.py --base <sub-step start>` | ✓ | ✓ | ✓ | ✓ |
| Reach (orchestrator): re-anchored and new rows, D as the only killer | ✓ | — | ✓ | ✓ |
| Release probe (design §1.5; `#[ignore]`): output to the record; not a gate | W7 | — | W1, W5–W8 | all |

## 8. Scaling tests (U; bare `Record`, `reseed(1)` unless stated; n ∈ {2 000, 20 000})

**The bound:** at 20 000, the total over the listed calls and the largest single call are each ≤ 2× their value at 2 000 (log n gives about 1.3×, linear 10× [I]). The walk workloads (W2, W3, W6 from the front, W8, W9) also run at S1, where `STEPS` cannot hide a linear term (Neon Q2).

| W | Build | Calls | Extra bound | Step |
|---|---|---|---|---|
| W1 | separate 40-sample chains, 1 000 apart | 1 000 receipts; 100 late-head moves | one run without `reseed` (Neon M5) | B3a |
| W2 | packed join (40) and short (20) chains | `place_untimed` from the end and from the first chain; a 1 000-head `move_untimed` cascade | each cascade move lands past the run (Sol); from the front, ≤ 4 visits per member at B3a | end: B3a; rest: B3b |
| W3 | W2 plus a head drop leaving a short piece, or an `end_finite`, mid-run | from the front | — | B3b |
| W4 | k heads one free sample apart, then n chains | one untimed 100-sample burst from the front | k = 100: 2× across n. k = n = 20 000: ≤ 8 visits per gap (report the constant) | B3a |
| W5 | packed join chains | 100 receipts; `join_by` cut mid-record; horizon `M` or random | `join_by` reads ≤ 2·(depth + 1) per J and ≤ 8·log2 n per receipt, reporting the maximum before it gates (Neon m6, Opus m5) | B3a |
| W6 | n chains, then a Stop near the end (Θ(n) ended regions), and one `abandon` | 1 000 receipts, placements and moves; 100 Stops with no receipt between, each at or after the last; placements from the front | each Stop after the first (which changes Θ(n)) ≤ 4·log2 n (Neon M6b; #47, #48); `A(0,40)`, n chains from 10 000, `abandon(100,100,105)` → `reseq == 0`, ≤ 2× (M6c; #49) | B3a; front: B3b |
| W7 | one chain of P = n pieces | B1.5 and B1.6; a halt past the chain's start | long head: `own == 0`, ≤ 4·log2 n; short head (`A(0,40)`, `A(40,10)`, P pieces, `d(0)`): `own ≤ P + 1`, then 0 at a second halt (Neon M6a; #46) | B1; B3a |
| W8 | n heads `A(1000+44i, 40)`; horizon `MIN` | `place_untimed(999, 999, Some(44n+100), 0, ON_TIME, MIN)` → `Some(1000+44n)`; at B3b also `Some(22n)` → the same | `overlap` ≤ `STEPS` + 6·log2 n per call (Sol M2; #43) | B3a; 22n: B3b |
| W9 | `arm(15)`, `A(100,40)`, `halt(100,150)` (Stop `[100,150)`), then n heads `A(1000+44i, 40)` | `place_untimed(1000, 1000, Some(40), 0, ON_TIME, MIN)` → `Some(1000+44n)` | at least one skip (Neon M2b; #55) | B3b |

## 9. Mutation rows

The orchestrator runs every row through `remote_mutate.py`. Each anchor is set at implementation and must match exactly once after `cargo fmt`.

### 9.1 Existing (155)

Every row keeps its filter. A row whose anchor stops matching is re-anchored in the same commit on the code now carrying its rule, with the **same wrong rule**, not a nearby fault with the same effect (Sol). With no site for that fault, it is retired and a new row naming the fault and a default-feature killer replaces it, both recorded in the sub-step's dispositions. A survivor is recorded as equivalent with a reason, or gets a test.

**Expected [I, by function]:** about 64 verbatim (`settle_*`, `lose`, `advance`, `carried`, `issued`, `book`, `stop`, `arm`, `move_switch`, the RM-41 ledger); about 23 at B1 (the fold, the pop loop, N99-01…11, the undo, I147-09/21, N47S5-59, N49B-22); about 68 at B3a (`halt_at` ×22 and `abandon` ×12, e.g. N47S5-136 stays "an abandon keeps the repeat live"; the hop, `c*`, handed-term, J and lookup rows; `prune`, `switch`, `apply`, `accept`, `drop_piece`).

### 9.2 New (`I146-NN`): mutation → default-feature killer

- **B1:** 01 stop 1 without representability → B1.1 · 02 the bound in i64 → B1.1 · 03 `B = g + min_first_send − 2` → B1.2 · 04 no stop 2 → B1.6 · 05 pop while `len > 0` → T:525 `rm_16_a_passed_join_point_is_dropped_and_the_newest_is_kept` · 06 pop only `first < now_k` → B1.3 · 07 undo leaves popped points → B1.4a · 08 undo leaves the raised front → B1.4b · 09 whole chain not re-inserted → B1.4a · 10 `end_finite` splits at `j ≤ e` → T:1725/1749 `n99_p2`/`p3` · 11 `end_finite` moves the back part → B1.5 · 12 `remove_head` pops the first point unconditionally → B1.8 · 13 no `len ≥ 1` assert → B1.7.
- **B2:** 14–21 a pull drops one operand (`max_front`, `max_join_end`, `first_key`, `last_front`, `adj`'s `L.last_front == key` (18) and `front == R.first_key` (19), `has_chain`, `max_ended_front`) → W-pull, W-adj, B2.1 · 22 split sends the key left · 23 `pred` uses `≤` · 28 withdrawn 2026-12-14 (equivalent under J4; the window is one slot) · 44 the overlap range includes the key at `front` → B2.1 · 24 J tests the node first → W-J · 25 J takes `None` as open → B2.1, B3a.4 · 26 constant priority → B2.2 at n = 512 (its filter selects only B2.2, so no 20 000-node degenerate tree is built in another thread; Opus m2) · 27 one fixed seed → `two_fresh_indexes_draw_different_priorities` · 29 the seek's range max one key short → B2.1 at S1 · 30, 31 no I1 asserts → B2.3a, b. Fix round 2026-12-14: 58 update asserts for a missing key, 59 the I1 assert reads counted, 66 J's left read uncounted → the assertion-visit tests · 60 the overlap seek uncounted, 61 a linear seek → `the_overlap_seek_counts_its_node_reads` · 62 `skips_capped` whenever a Stop lies above → W-cap-far · 63 the Stop meets at `k <= f` → B2.1 (progress assert) · 64 no close-gap check, 65 no joins/len assert → their `should_panic` tests · 67, 68 c* without the deadline, any join chain as c* → B2.1.
- **B3a:** 32 repeat without `end == M` → B3a.2 A · 33 J over keys `≤ b` → B3a.4 (b) · 34 holders at `front ≥ k` → B3a.5 · 35 `c*` without `end == k` → B3a.7 · 36 raw-`seq` equality → B3a.1 · 37 later ended not re-sequenced → B3a.12 · 38 a halt keeps chain `seq`s → B3a.13 · 39 a moved head keeps its `seq` → B3a.1 · 40 prefix `max_ended_front ≥ old` → B3a.10 · 41 `pred` alternative without `join` → B3a.6 · 42 no monotonicity check → B3a.11 · 43 the advance never seeks → W8 · 45 the first met front → B3a.14 · 46 `own_fronts` for every chain → W7 · 47 a halt enumerates every entry, 48 every ended region → W6 · 49 an abandon re-sequences later chains → W6 · 50 `prune` keeps an ended region fronting at `now_k` → E:686.
- **B3b:** 51 a landing on any key counts → B3b.2 · 52 no Stop-holds-`k` guard → W-guard · 53 cap always `M`, 54 inclusive cap → W-cap · 55 a cap at a Stop below `k` → W9 · 56 no skip → W2 from the front · 57 the first hop's landing not counted → W-cap (`skips_capped == 0`), W-guard (no Stop refusal).

**Equivalent:** stop 2 `≤` → `<`, stop 1 removed (one extra read each); `STEPS` ±1, the count not reset, the seed's derivation (cost only); a halt's `>` → `≥` on ended fronts at `stop` (the value stays `stop`); the skip's `debug_assert` and J4 in `check()` (checks; #51 and D exercise them).

### 9.3 At landing

`old.rs`, `shadow.rs`, D and the `old-record`/`shadow` features go. No existing row loses a killer (§0); every new killer is in U, X, T or E. D's place is taken by B2.1 at `STEPS` 1 and 32 with its witnesses, the named literals, the scaling tests, about 200 `staging`/`ended`/`booked_bytes` spec tests, the Provider suites, and B0's seven regressions moved to T. `full_view`, its types, the counters and `STEPS` stay; the differential against today's record is lost.

## 10. Hardware audit

All still right, as each reads only answers: `hardware.rs:1415`, `:1501-1513`, `:1973`, `:244` (a lead that can only shrink), `hardware_reactor.rs:32`; the rehearsals `fake.rs:11676` and `uhd_reactor.rs:163` are in the shadow run. **No rehearsal owed:** answers are pinned equal, so the device gets the same commands, and no Provider code, refusal, timing row, Manifest field or Ceiling changes.

## 11. Spec text and refusals

No rule text or refusal changes (no EA-16 check); the RM-15/16/37/41 `*Test:*` lines stay. No KL, version or changelog entry; `rules.py` runs for anchors. The §3.7 costs go into #146's closing comment.

## 12. Not checked
Nothing was run: the **[I]** literals (M, 3044, 144, 150 with one read at 140, 154, 184, 244, 3050/94, 3150, 3194, the ended orders with 344 rather than Neon's 350, 1536/1540) and the constants are in Failing-first. §9.1 counts by function, not by diff. Whether D reaches B1.2's edge is unknown. B3b.1 (c) holds whichever way the first hop counts.
