# 56 — #147: the booking record after a halt (a halt ends chains)

Accepted (owner, 2026-12-13) and implemented as #147 step A ([dispositions](reviews/i147-dispositions.md)). This is the step-0 design as revised three times; the Revision tables at the end say what each review changed. Read Revision 3 over §3 where they differ: a switch a halt reached settles its outcome only and adds, cuts and removes no region, so `Halted.reach`, the `[b, reach)` geometry and any repeat identity on an ended region (§3, Revisions 1–2) are superseded; `apply` reads live chains only and only for a switch no halt reached. §7 (#146, an index over the record) is not decided here: it gets its own step 0. Paths to review files named below are in the step's record directory outside the repository.

Opus, read-only, on `main` 81505773. Revision 1 (2026-12-13) follows the design reviews (`fable-`, `astra-`, `neon-design-review.md`) and `owner-decisions.md`; revision 2 (the same day) follows the test-plan reviews (`sol-`, `neon-plan-review.md`). Revision 3 revises only the switch settled under a halt, after the three-strikes note in `code-dispositions.md` (code on `work/i147` 18d8de53, main's record in `staging/old.rs`). Scope: A (#147) only; B (#146) gets its own step 0 after A lands (§7). The tables at the end give every finding's disposition.
**V** = verified (path:line, or the probe in §1); **I** = inferred. Paths are relative to `crates/`; `staging.rs` is `ezsdr-radio/src/staging.rs`.

## 0. Recommendation

**A halt ends chains.** A halt is a Stop, `Provider::stop`, a loss, a Replay device end, or the owner's repeat abandon at its cursor. Every chain a halt keeps leaves the chain list and becomes an *ended region* `Ended { start, front, floor }`:
- It has no `end`, no `joined`, no `join` and, since revision 1, no `repeat` flag.
- `front` is the region the halt left (RM-16).
- `floor` is the front below which no later halt cuts a short head the halt may have handed.

How the record treats chains and ended regions:
- `chains` holds only bookings that no halt has reached, and their fronts are never capped.
- Structure transitions read `chains` only: join, `end_finite`, `close`, `continuation_open`, drop, move, a head leaving, and a switch's playing repeat. #147's raise paths therefore have nothing to read.
- Accepted-region readers take chains and ended regions from one helper: overlap, placement, `held_until`, `region_move`'s accepted test and the hand-over rule. The Stop region keeps its own two readers, as today: it is never an accepted region or a booking that may have been handed (§3).
- An ended region only shrinks, with no exception: every later halt sets `front = min(front, max(stop, floor))` whatever its start, and prune drops it. Nothing else writes one, and a switch neither reads nor writes one (revision 3). F3's raise is dropped (§3).

**Switches and unique starts.** A switch that no halt reached ends the one live repeat chain that starts at or before its boundary `b` (one that starts at `b` leaves whole) and starts a live repeat at `b`; with no live repeat it settles `Cancelled`. A switch that a halt reached settles its outcome and nothing else: it adds, cuts and removes no region, since the halt's regions already hold what the device can play (revision 3). A dropped head's chain restarts at `min(old + len, head_end())`. These rules keep chain starts unique and chain payloads disjoint, and `check()` asserts both after every operation.

**User-visible change:** the #147 class. A booking at or after a halt's cap that a later transition refused by mistake is now accepted. Revision 1 adds one case the UHD Module can reach (M1, §2). Revision 3 changes two verdicts outside the class (A1 on the Mock; T1 at a coincidence on the Mock and the UHD), for a timed `SendAsapAndFlag` burst inside the span a switched waveform played before a Stop's bound (§3, A1 and T1). That is an owner question (§11).

**Tests (Fable M1):** a shadow oracle runs today's record beside A through the existing Provider suites; an in-grammar differential and named regressions with stated verdicts cover the rest (§8). **Rejected (§5):** (a) truncate the span and keep the chain; (b) freeze it (round 6); (g) store the cap and clamp every write; (f) collapse into the Stop region; a targeted F3 (§3); a switch's own region under a halt.

## 1. What is wrong today

After a halt, `Chain` keeps `end` and `joined`; only `front` is capped [V staging.rs:166–181, :1548–1573]. Four writers later raise `front` past that cap:
- `left_without_head` takes the max with every piece's standalone front [V :221–232]. `drop_piece` and `move_head` reach it through `remove_head` [V :1815, :1825–1838].
- `end_finite` splits the chain at `e` and re-frames the rest [V :1420–1435].
- A second halt that cancels a chain the first halt cut computes that chain's share of the Stop region from `own_fronts` over cancelled pieces [V :1554].
- F3 sets "the last repeat starting before the cursor" to cursor + 5 [V :1737–1739]. When the abandoned repeat starts at the cursor, F3 raises an earlier, stopped repeat instead (Astra M1 = Neon M1).

**Probe.** I ran a test file in a `/tmp` copy of 81505773 (debug build, review target; the copy is deleted). Gap 15.
- **P1** [V]: `accept(0,100)`, `accept(100,100)`, `accept(200,1000)` (joined), `halt(50,250)`. The first start ≥ 240 free for 10 samples is 250; after `drop_piece(0, Some(100))` it is 1204.
- **P2** [V]: the same chain, `halt(50,250)`, then `end_finite(150)`. The first free start is again 1204.
- **M1** [I, Astra's trace, not probed]: `accept(0, repeat)`, `halt(10,100)`, `accept(150, repeat)`, `abandon(150, now 70, …)`. On main, `accept(100,40)` is then refused, although `[100,144)` is free.

The frozen patch's #147 tests (`…/2026-12-12-n55b/b1-frozen-round6.patch`:1683–1995) fail on main and pass under A. The rest pass on both [I, by trace].

## 2. User-facing contract

After a Stop, `Provider::stop` or a device loss on a transmit stream, the following holds.

**What a halt leaves.** Each burst that starts before the halt's instant `t` keeps exactly the region the halt left it (RM-16), and never more than it had:
- A burst of at most 32 samples, which the halt may already have handed as one closed burst, keeps its region up to the later of `B` and its own front (its padded end plus `g`).
- Any other burst keeps its region up to the Stop's bound `B`.

Bursts from `t` on are cancelled. If one of them starts before `B`, the Stop leaves a region from `t` to `B`, or to the own front of such a short burst it may have handed.

**Nothing afterwards extends that region.** This holds for an abandon, a late drop, a refused configure, another Stop, a loss and a switch settling. A later halt may shorten the region, but never below a short burst's own front. A repeat abandoned at its cursor ends at the cursor plus five, or where a halt already ended it.

**Bursts booked after the halt** are judged against those regions and the bursts booked since. At or after the regions a burst is accepted, and an untimed one is placed there. Inside them it is refused (`UR-21: the burst overlaps an accepted booking` on UHD, `MR-16: burst overlaps an accepted booking` on the Mock). A timed `SendAsapAndFlag` burst that meets only the Stop region moves past it (RM-16). No booking joins a stopped burst.

**Which refusals change.** Refusals of a burst at or after a halt's cap that a later transition had raised. Revision 3 adds one rule, an owner question (§11): when a switch settles under a Stop, the span its new waveform plays up to the Stop's bound keeps the kind the Stop gave the old repeat. That span is accepted (a timed `SendAsapAndFlag` burst there is refused) if the old repeat started before the Stop's instant. It is the Stop region (such a burst moves past it) if the old repeat started at that instant. A second Stop no longer changes it (§3, A1 and T1).

**MockRadio: none, apart from revision 3's two cases.**
- Among the halting, drop, move and abandon transitions, the Mock calls only `stop_played` [V mock-radio/src/lib.rs:1495].
- A Stop after a Stop only lowers what it keeps [V staging.rs:1557–1561]. With `t` not decreasing, it cancels no chain an earlier Stop cut [I].
- On the `ideal` profile, a switch at its repeat's own start leaves two chains at one start on main (Neon M2a). A replaces the repeat instead; every verdict stays the same [I]. A Stop at that instant cancels the repeat. The switch still applies, but its span is the Stop region (§3, T1). The Mock settles a sent switch at every Stop and goes on booking [V mock-radio/src/lib.rs:1495–1498], so a second Stop before `b` is A1 (§3).

**UHD: one path, M1.** A repeat booked after a Stop whose first send takes nothing is abandoned at its own start [V staging.rs:988–998: the cursor is the open booking's next sample plus the samples taken; provider/tx.rs:801–817].
- On main, F3 then raises the earlier stopped repeat to cursor + 5 and refuses bookings in the free span between them. A accepts them. This path was not run on the FakeDevice.
- While a halt is queued, drops, moves, refused configures and finite abandons are skipped [V staging.rs:1010–1022, :1141; tx.rs:1304–1323].
- Once the halt is read, the owner holds no earlier booking except an open one that has issued [V staging.rs:1073–1079]. `stop_now` ends that one without an abandon [V tx.rs:1419–1420].

**Replay: none** [I].

No KNOWN_LIMITATIONS entry changes (§6).

## 3. Design A

**Data.**
```
Bookings { chains: Vec<Chain> /* no halt reached them */, ended: Vec<Ended>, region, … }
Ended    { start: i64, front: i64, floor: i64 }   // start < front, floor ≤ front
Halted   { at, stop, played }                     // as on main (revision 3 deletes revision 2's `reach`)
```
What stays as it is:
- RM-41's ledger is untouched; it never reads a chain [V staging.rs:1234–1235].
- `TxBook`, both Providers and the public API of `Bookings` are untouched. `chains` is private [V :1230].
- The ended list replaces the cut chains one for one, so no reader scans more than it does today [I].
- Estimated size: about +90/−45 lines in `staging.rs` [I].

**Halt (`halt_at`, every halt).** `handed = stop − 5`, `own = own_fronts(handed)` and `short = short_head()`, as today [V :196–211].
- A chain that starts before `t` becomes `Ended`, with `front' = min(front, short ? max(stop, own) : stop)` and `floor = short ? min(own, front') : MIN`. This is today's cap, moved.
- A chain that starts at or after `t` is cancelled. It is removed, and its share of the Stop region is as today: its pieces are real.
- Every ended region, whatever its start (Neon M3), takes `front = min(front, max(stop, floor))`. It leaves once `front ≤ start`. In grammar, where `t` and `B` do not decrease, this changes no ended region (§6).
- Chains are capped before the pending switch settles, as today. The Stop region's hull and `cut_pieces` are unchanged.

**`apply` (RM-37): the new repeat at the boundary `b`.**
- **No halt reached the switch** (only `advance` applies one). This is unchanged from revision 2.
  - The one live repeat chain that starts at or before `b` leaves the chains. It becomes `Ended { start, b }`, or nothing if it starts at `b` (Neon M2a).
  - The new repeat is a live chain at `b` with front MAX.
  - With no live repeat (it was dropped or moved, out of grammar), the switch settles `Cancelled` and nothing is added (Fable M2, Astra M3).
- **A halt reached it (revision 3).** Only the outcome is settled: no region is added, cut or removed, and a live repeat booked after the halt is not touched (Astra M2). In grammar, `b` is below the first halt's bound `B`, since otherwise the switch settled `Cancelled` [V staging.rs:1730–1760 on the branch]. The halt therefore already holds what the device can play from `b`:
  - if the old repeat started before `t`, its ended region `[start, B)`;
  - if it started at or after `t`, the Stop region `[t, B)`.

  In grammar a later halt does not lower that ended region, and the Stop region only grows until prune passes it [I].
- **Deleted.** `Halted.reach`, `Ended.new_repeat` and `Ended.repeat` go, together with `apply`'s halted branch (the cap at `b`, the start past a chain joined at `b`, the start guard) and `halt_at`'s two lines that read `new_repeat`. `Halted` is main's `{ at, stop, played }` again, and `Ended` is `{ start, front, floor }`.
- **Outcome.** As today, settlement decides it before `apply` runs; `apply` changes it only in the no-halt case with no live repeat. `abandon` does not overwrite `halted.stop` (revision 2), and settlement is unchanged [I, c2 at tests/staging.rs:2768].

**Traces of revision 3's rule against main** (`staging/old.rs`) [I, by hand; not run]. `rep@s` is a repeat booking, `sw(b, now)` a sent switch, gap 15. *Accepted*: `region_move` keeps a timed burst at its instant and `accept` refuses it; *Stop region*: `region_move` moves it past. Replay has no switch in any row [V provider/control.rs:654–657].

| # | Sequence (source) | main | Rule | Changed verdict | Provider reach |
|---|---|---|---|---|---|
| S1 | `rep@0; sw(100,10); halt_played(50,150,145); settle_unresolved()` (one Mock Stop) | `[0,100)` and `[100,150)`, accepted | `[0,150)`, accepted | none | the usual case |
| A1 | S1, then `halt_played(50,150,145)` (Astra M1) | `[0,100)` accepted, `[50,150)` Stop region: `region_move(100,10)` gives 150 | `[0,150)` accepted: the burst stays at 100 and is refused | a timed `SendAsapAndFlag` burst in `[b, B₁)` after a second Stop at or before `b`: moved becomes refused; the rule gives what main gives after one Stop, and what the UHD gives | Mock: two Stops before `b` (pinned by `o1_mock_i147`). UHD: only a Stop read exactly at `b`, or a loss, after which nothing is booked [I] |
| N1 | S1, then `halt_played(80,180,145)` (Neon M1) | `[80,180)` Stop region: `first_free(100)` 180, `accept(150,10)` refused | `[0,150)`: 150, accepted | `[B₁, B₂)` becomes free: #147's class, since the second Stop extended the first's cap through main's re-created repeat (the UHD on main leaves 150 free too). Also A1's change in `[100,150)` | as A1 |
| N1′ | `rep@0; sw(100,10); halt(50,150); halt(60,102); settle_unresolved(); abandon(100,50,0)` (Neon M1) | `[0,105)` (F3) and `[100,105)` Stop region | `[0,102)` | `[102,105)` free | none: a decreasing bound, and the UHD settles only at the Manifest |
| A2 | `rep@0; sw(100,50); halt(80,160); halt(90,95); rep@95; advance(100)` (Astra M2) | the repeat at 95 is cut at `b`: `first_free(100)` 160 | it stays live: `None` | yes | none: decreasing bounds |
| N4a | `rep@0; sw(100,10)` unissued, `issued`; `drop_piece(0); halt(60,200); acc 65/35, 100/40, 140/40` joined; `prune(110); carried(Unknown); drop_piece(65,Some(35))` (Neon M4a) | two chains at 100, `[100,200)` | one chain `[100,184)`; `check()` passes | `[184,200)` free | none: the playing repeat is dropped |
| N4b | `rep@0; sw(100,10); drop_piece(0); halt(60,250); acc 65/35, 100/40; advance(100); halt(110,200)` (Neon M4b) | 150 refused (`[100,200)`) | 150 accepted | yes | none: as N4a |
| N4c | `rep@0; sw(100,10); drop_piece(0); halt(60,250); acc(100,40); advance(100)` (Neon M4c) | `[100,250)` | `[100,144)` | `[144,250)` free | none: as N4a |
| O1 | as N4c with `halt(60,150)` (Opus m1) | 144 refused | 144 accepted | yes | none: as N4a |
| T1 | `rep@100; sw(100,100); halt(100,105)` | `Applied`; `[100,105)` accepted and Stop region: `region_move(101,…)` refused | `Applied`; `[100,105)` Stop region only: moved to 105 | a timed `SendAsapAndFlag` burst in `[b, B)` when the Stop came at the repeat's own start: refused becomes moved | a coincidence: `switch` needs the repeat started by the receipt sample, so the receipt and the Stop both fall on its first sample (Mock, UHD) [I]; `b` there needs the Mock's `ideal` profile |
| T2, T4, T5 | `rep@0; sw(100,·)`, then T2 `halt(80,160); halt(90,95)`, T4 `halt(10,160); halt(20,80); acc(80,10); halt(85,120)`, T5 `halt(80,160); halt(90,110)`; `advance(100)` | holds up to 160 | up to 95, 105 and 110 | the rest up to 160 is free | none: decreasing bounds |
| T3′ | `acc(0,40); halt(10,30); rep@50; sw(100,50); drop_piece(50,None); halt(60,150); advance(100)` | `Applied`, `[100,150)` | `Applied`, nothing | `[100,150)` free | none: the playing repeat is dropped |
| T6 | `rep@0; sw(100,0); halt_played(50,MAX,MAX); advance(100); sw(200,100)` | the second switch is accepted | `NoPlayingRepeat` | yes | none: a saturated bound |
| T8 | `rep@100; sw(100,100); halt(101,106)` | two chains `[100,106)` | `[100,106)`, ended | none | — |
| T3, T7, T9 | no halt reaches the switch: T3 is T3′ without its halt; T7 `rep@100; sw(100,100); advance(100)`; T9 `rep@0; sw(100,50); advance(100); sw(200,150); advance(200)` | T3 `Applied`, `[100,MAX)`; T7 two chains at 100; T9 `[0,100)`, `[100,200)`, a live repeat at 200 | T3 `Cancelled`, 100 free; T7 one chain; T9 the same | T3 only (revision 2) | none: T3's playing repeat is dropped |

So the rule changes no in-grammar verdict except A1, N1 and T1. N1's `[B₁, B₂)` is #147's class; A1's and T1's region kind is the owner question (§11). Keeping main's verdicts needs the switch's span as a region of its own that a later halt at or before `b` turns into the Stop region, with the old repeat cut at `b`: the geometry of the three strikes (§5).

**`abandon` (UR-22, repeat): a halt at the cursor.**
- **Steps, as today:** set aside the chains and ended regions that start at or after `s = cursor + 5` (`later`; the patch test `rm_16_an_abandon_below_a_later_frozen_chain_…` needs ended regions there), run `halt_at(cursor, now, s, MAX)` and `cut_pieces`, and apply the value rule if `later` is empty.
- **F3 is dropped (Fable m2).** The trace covers every abandoned repeat:
  - (i) A chain: the halt gives it cursor + 5.
  - (ii) Ended by a halt still queued: the owner hands over only below an instant read while no Stop waited [V tx.rs:484–485], so `B ≥ cursor + 5` and the halt's `min` gives cursor + 5.
  - (iii) Ended by a loss: nothing is booked after a loss [V provider/control.rs:398], so its region is never read.
  - (iv) Starting at the cursor: it is cancelled, and the Stop region keeps `[cursor, cursor + 5)`.

  F3's raise is therefore observable only as M1's wrong target, or out of grammar (its pinned test puts a Stop bound of 7 below cursor 10 [V tests/staging.rs:1589–1597]).
- **Rejected alternative:** aim F3 at "the last booking at or before the cursor, if it is a repeat". That fixes M1 but keeps the `repeat` flag, an identification rule and principle 2's one exception, all for a raise no Provider sequence needs.

**Other transitions.**
- **`prune`** also drops ended regions whose front is at or before `now_k`.
- **`remove_head`:** the chain restarts at `min(old + len, head_end())`. A single-piece chain or a repeat leaves whole, as today.
  - `old + len` is the head's booked end. Prune thins `joined` to the points past `now_k` plus the newest [V staging.rs:1516–1519], so `head_end()` can lie past the head.
  - Neon's sequence `acc 0/50, 50/50, 100/50; prune(60); drop_piece(0, Some(50))` leaves `joined = [100]`. The restart at `min(50, 100) = 50` keeps `[50,100)`; revision 1's `head_end()` dropped it.
  - The `min` stops a too-long length at the first join point the record holds (Fable M2: `drop_piece(0, Some(80))` on an unpruned 0/50+50/50+100/50 restarts at 50).
  - There is no `debug_assert!`, so tests in the default profile exercise the rule (mutate.py builds in debug).
  - A wrong length after prune thinned the head's own join point is not caught; the caller passes the booked length (C6).
- **`end_finite`** finds the finite chain that holds `e − 1` (`start < e ≤ end`, `end < MAX`); repeats are skipped (Neon minor 3). Its `e < c.front` guard becomes a `debug_assert!` (Fable m3), and `arm` debug-asserts `gap ≥ CLOSE_GAP`, which every Provider already arms [V staging.rs:161–164] (the tests arm 15, 30 or 10⁶ [V grep]).
- **`move_head`:**
  - A start that an ended region holds (`start ≤ old < front`) is refused, as a non-head is today.
  - A start that nothing holds is moved as a pruned or halt-cancelled head is today [V tests/booked_bytes.rs:356–363]. A joined piece past a cap is now such a start, where main refused it as a non-head. No Provider moves a booking after its halt [V tx.rs:1304–1323; replay/tx.rs:857–865; the Mock never moves].
  - The rollback saves and restores only the head's chain at its index, not the whole list (Neon minor 4): O(P_head), with the same result.
- **`join_by`:** the docs of `Bookings` state that it is non-decreasing in the sample, which both Providers' forms are [V provider/core.rs:1054–1055; mock-radio/src/time.rs:15–19]. A reads it at single samples only; B adds the check (Fable m4).

**Readers.**

| Accepted regions: chains and ended regions, through one helper | The Stop region: its own readers, as today | Structure: chains only |
|---|---|---|
| `chain_front` (`region_move`'s accepted test), the first two terms of `held_until`, `accept`'s `Handed` check and the subject of `may_be_handed`; together with the Stop region, `meets` and `met_front`; through them, `first_free`, `place` and `region_move` | `region_met` and `held_until`'s third term [V staging.rs:1852–1859, :1876–1884]. It meets a burst and holds a sample, but it never keeps `region_move` at its instant and is never a booking that may have been handed | `joinable`, `continuation_open`, `close`, `end_finite`, `drop_piece` / `remove_head` / `left_without_head`, `move_head`'s head and non-head tests, `switch`'s playing repeat, `apply`'s old repeat, `may_be_handed`'s open-join test |

Revision 1 put the Stop region in the one helper, which is wrong (Sol, Neon plan M3). Their cases pin the split. Sol: `acc 100/40; halt(90,110)`, then with horizon 120 `acc(50,1)` is `Ok` and `first_free(50)` is 50. Neon: `acc 0/100, 120/100; halt(110,150)`, then `region_move(95, Some(20))` stays at 95, since it meets the ended `[0,104)`.

**`check()`** is test-only and runs after every operation in every harness. It asserts:
- Starts are unique across chains and ended regions, and chain payloads `[start, end)` are disjoint.
- No chain is capped: a finite chain's front is at least end + 3, and a repeat's front is MAX.
- Every ended region has `start < front` and `floor ≤ front`.

Across each operation, the harnesses also assert the #147 property itself:
- No ended region's front rises (matched by start).
- A chain that becomes ended gains nothing.
- Under a halt, a switch adds, cuts and removes no region (Sol: matching starts alone misses growth under a new start).

## 4. Principles for the corner cases

1. **A halt ends; nothing extends.** A booking a halt reached is an ended region from then on. A dispatch move of a booking the record no longer holds books it anew, as on main.
2. **An ended region only shrinks.** Later halts lower it, never below its floor, and prune removes it. Nothing else writes it, a switch included. There is no exception.
3. **The floor is fixed** at the halt that ended the chain: the short head's own front, as capped then. A later halt that proves less was handed keeps the floor, which is conservative by at most `g` and happens only out of grammar (§6).
4. **Joins** touch chains only. A booking at an ended region's front starts its own chain, and `continuation_open` reports that chain's start as it does any head's [V staging.rs:1411–1413] (Sol #10).
5. **Hand-over horizon:** chains and ended regions may both have been handed; open joins are chains only. This is today's rule.
6. **Equal starts** do not occur [I; `check()`]: inserts meet nothing; splits and a head's restart stay inside the chain's span; a switch with no halt replaces the live repeat at its boundary, and under a halt adds nothing.
7. **Prune** uses one rule for chains and ended regions.
8. **Abandon:** a repeat's abandon is a halt at its cursor and nothing more. A finite abandon (`end_finite`) reads chains only, so it cannot reach what any halt ended.
9. **`Provider::stop`, a loss, Replay's device end** are halts with no special case. `played` decides only switch outcomes (RM-37). A saturated bound (MAX) leaves ended regions at MAX, and they stay ended.
10. **Switches.** With no halt, a switch ends the live repeat at its boundary and starts a live one, or settles `Cancelled` when no repeat plays. Under a halt it settles its outcome only: the halt's ended region or Stop region already holds what the new waveform can play, with the kind the halt gave the old repeat. The first halt that reached the switch decides the outcome.
11. **Transitions aimed inside an ended region:** a drop, `end_finite`, close or move changes no chain and no region, and the move is refused. RM-41's ledger keeps its own rules (note 55 §13).

## 5. Alternatives rejected

- **(a) Truncate the span at the cap and keep the chain in the list.** The truncated chain still takes every structure transition, and the length rules misread it: a 100-sample head cut to 25 becomes a short head to `left_without_head`, `own_fronts` and `closed_short`. Round 3 of note 55 B1 failed this way [V `b1-three-strikes-note.md`].
- **(b) Keep the planned span and mark it frozen** (the round-6 patch). The frozen chain stays where every structure reader scans, with three bounds to choose from; six rounds each found a reader that chose the wrong one [V three-strikes note; `b1-dispositions.md`].
- **(g) Store the cap and clamp every front write to it.** The smallest patch for the symptom, but every reader still sees the stale structure and every future writer must remember the cap: the recurrence the ledger counts, 19 issues under `planned-state-read-as-actual` [V plan/maintenance/failure-mechanisms.md:9].
- **(f) Collapse everything a halt keeps into the Stop region's hull.** It changes verdicts before the halt's instant, and `region_move`'s choice between refusing and moving a burst, with no gain.

**Targeted F3.** Rejected in §3. The i146 treap is a #146 option and belongs to §7.

**A switch's own region under a halt** (revision 3). Rejected in favour of none:
- **`[b, reach)` with the old repeat cut at `b`** (revision 2, and the branch's `new_repeat`, `Ended.repeat` and start past a join at `b`). Each piece needed a rule against the halt's own regions, and the code review and re-checks found five findings of that one mechanism (`code-dispositions.md`; Astra M1, M2; Neon M1, M4a–c; Opus m1).
- **Main's verdicts kept.** The span stays accepted until a later halt at or before `b` cancels it. That needs the same geometry, for A1's and T1's region kind only (§3).

## 6. Check against the contracts

- **RM-14.** A start moved at dispatch is judged against every other region and refused when it meets one [V design/07-radio-model.md:170; staging.rs:1840–1844]. Ended regions are regions, so nothing changes.
- **RM-15.** Amend it with one sentence plus a Test line (P1, M1, Neon M3b), replacing "a repeat that UR-22 abandoned keeps it up to its cursor plus five":
  > Nothing after a halt extends what it left: an abandon, a dropped, moved or refused booking, a switch settling or another halt keeps or shortens it, never below the front of a short head that may have been handed. A repeat that UR-22 abandoned ends at its cursor plus five, or where a halt already ended it.
- **RM-16.** Unchanged in grammar [I]: with `t` and `B` not decreasing, `min(front, max(B₂, floor)) = front` for every ended region, and for the chains that exist at a Stop the floor equals today's `own_fronts`.
- **RM-37.** Outcomes are unchanged, T1's included. Under a halt the switch adds no region: what its new waveform can play lies in the halt's regions, with the kind the halt gave the old repeat (A1 and T1, the owner question). The branch's RM-15 sentence ("a switch's boundary ends the repeat it replaces there") then holds only for a switch no halt reached, and should say so. Out of grammar, a switch that no halt reached and whose repeat left settles `Cancelled` where main settled `Applied` over nothing (T3). This is a precondition in the code, with no spec text.
- **RM-40 (Replay).** Replay calls `stop_played` and `drop_piece` under its guards [V replay/tx.rs:591–603]. Unchanged.
- **RM-41.** The ledger is untouched, and equal records still give equal verdicts.
- **EA.** EA-16 cites RM-15 only for untimed placement [V design/16-easy-api.md:359]. Unchanged.
- **KL.** KL-13, KL-29 and KL-36 to KL-39 (which cite RM-15/16) and KL-59 (RM-41) need no change [V grep]. #147 is a defect, not a Ceiling.
- **An abandon below a queued Stop's `t`** (Fable M1) cannot reach an ended region in `[cursor, s)` in grammar [I]. The abandoned repeat starts at or before the cursor and blocked every later start while it played, so an ended region past it was booked after the Stop, at or after `B ≥ s`, and sits in `later`. A kept short head whose pieces run past the cursor is excluded the same way. The shadow counts both.

## 7. B (#146), later

**Direction.** The owner set B1/B2 on top of A. The orchestrator decided to redesign B in its own step 0 after A lands, with a small measured workload.

**What A gives B:** unique starts and disjoint chain payloads (checked), no capped chains, and total rules for drops, switches and `end_finite`. **What it does not give:** disjoint regions (probe P3 [V]: with no Stop and gap 3000, a drop leaves a short piece whose region `[100,3110)` contains the next chain `[114,158)`), or a bound on ended regions (one abandon can end 50 000 chains that stay unpruned for the 10 ms window, Neon M5.1).

**Options from the reviews** (no recommendation yet):
1. **B1/B2 with overlap-aware runs** (Fable M3, §4). Chains ordered by start; a run is exact adjacency, so an overlap or a gap ends it; `first_free` jumps from run end to run end with one bounded step at each, as a fixpoint over chains, ended regions and the Stop region. The overhang bound is `front ≤ end + D`, with `D` from the largest gap ever armed (Neon M4). Short gaps stay O(k).
2. **One augmented interval tree over chains and ended regions** (Neon): `(start, front)` with subtree `max_front` and `max_gap`, plus a `BTreeMap` and `BTreeSet` for structure. Neon claims O(log N) in every row, for about 180–250 lines; the i146 treap's aggregates can be reused now that A removed its divergences.
3. **Accept O(k) short-gap crossing and record it** (Fable §4): B1 with exact runs, no tree, and the short-gap case recorded in #146.

**Workloads each option must meet.** Correctness is judged against A's record; cost is measured with a work counter over the whole operation, at 1 and 200 MS/s.

| # | Workload | Source |
|---|---|---|
| W1 | 200 000 separate chains: a receipt (258 µs today) and an untimed move (5.8 ms) | #146 |
| W2 | 20 000 packed untimed chains: placement at the end (269 ms in all today) and repeatedly from the front | #146, Astra M4 |
| W3 | One overlap inside a packed run (a drop leaving a short piece, or an `end_finite` split), then placement from the front | Fable M3, Astra M4, Neon M5 |
| W4 | Short gaps: 40-sample heads one free sample apart; untimed bursts behind a timed slot schedule | Astra M4, Neon M5, Fable §4 |
| W5 | Expired joins before open ones with the horizon past the chains; a receipt before chains whose deadlines passed | Astra (i146 4b, 4c) |
| W6 | 50 000 ended regions from one abandon or Stop, then receipts, placements and moves before they prune; Stops without receipts | Neon M5.1, Fable m7 |
| W7 | Repeated head moves or drops on a P-piece joined chain (rollback and survivor fronts) | Astra M4, Neon M5 |
| W8 | Correctness only: re-arming to a smaller gap after an overhang; prune of a P3 nest; the `join_by` check and its i128 midpoint | Neon M4, minor 1 |

Each option also says what it makes impossible. Neon names three cases: fixing the join skip (§11) changes B2's exactness, walks grow with the rate, and `join_by` must stay monotone.

## 8. Tests (A)

**Harnesses, and what each one sees** (Fable M1, §5; Astra; Neon):

| Harness | Sees | Blind to |
|---|---|---|
| Named regressions with stated verdicts | where A differs from main by design: the #147 class, F3, the switch, drop and `end_finite` rules | anything not named |
| Shadow oracle over the Provider suites | every divergence on sequences the Mock, FakeDevice, Replay and parity suites drive, with no grammar assumption; it counts the grammar's assumptions | sequences the suites do not drive; errors main and A share |
| In-grammar differential (generator) | divergences on generated in-grammar sequences beyond the suites | the #147 class and the out-of-grammar rules (excluded); shared errors |
| `check()` and the never-rises property, inside all three | a broken invariant or any raise of an ended region, whichever harness drives it | verdict errors that keep the invariants |

**Shadow oracle.**
- **How it plugs in.** A test-only `ezsdr-radio` feature puts a wrapper in the place of `Bookings`.
  - No dev-dependency enables it: `cargo test --workspace` unifies features, so the wrapper would also run `ezsdr-radio`'s own out-of-grammar tests (Neon plan M4) [I].
  - Instead, one extra command at the step's gate runs the Mock, UHD and parity suites with it (`cargo test -p ezsdr-mock-radio -p ezsdr-radio-uhd -p ezsdr-acceptance --features ezsdr-radio/shadow`). The review record keeps its result.
  - The wrapper holds today's record (copied verbatim, test-only) and A's. It forwards every method that `TxBook` and the Providers call (the private `clip_piece` included), compares every return value, and runs the probe set after each mutating call.
- **Classifying divergences.** The wrapper tracks halted starts. It stops comparing a record, and lists the test, when the old record does one of three things: raises the front of a chain a halt capped, fires F3, or runs `apply` under a halt (its chain at `b`, from which A1, N1 and T1 differ). From then on the old record stays wrong; M1's divergence, for example, shows only at a later `accept` (Sol, Neon). Any divergence before that point fails.
  - Expected in today's suites: the Mock's switch-and-Stop tests, which keep their own verdicts and `check()` [I].
  - The M1 FakeDevice test opts out and states its own verdicts.
- **What it counts.** Halts whose `t` or bound decreases (Replay halts at `close_at`; Fable M1), abandons below a queued Stop's handed bound, and structure calls aimed at ended regions.
- **Cost.** About 100 lines of forwarding plus the copy, removed in B's step.

**In-grammar differential.** The same old record and classifier, with a generator inside the Providers' grammar: halts whose `t` and bound do not decrease; repeat abandons at a cursor past the playing repeat's start, at most `B − 5` of a queued Stop (M1 is a named regression); switches on the playing repeat through `issued`, `carried`, `advance`, `lose` and `move_switch`; drops with the booked length; `end_finite` only at a finite booking's end; no structure call aimed at a booking a halt reached or a switch replaced; `book` and `until`. It drives every public transition in that grammar, including `settle_unresolved`, `lose` after it, `cancel_switch`, `close`, and the untimed placement and move (Neon plan). It reuses the i146 generator with Astra's coverage gaps closed.

**Probe set**, on clones after every operation: `accept`'s verdict (`Ok`, `Booking`, `Handed` or `Booked`) and `region_move` at every region boundary ± 1 and a few origins, with no hand-over horizon and one past every start, an on-time and an expired `join_by`, finite and repeat lengths, and a binding generated-byte bound (Neon, Sol); `first_free` and `place` from them; `continuation_open` at every chain end; `stageable` at the bound; `held_bytes` and `piece_count`; `take_settled` in order; `pending_switch`. The Stop region is compared apart from the accepted regions, since equal unions can move a burst differently (Astra; staging.rs:1485–1491).

**Named regressions**, failing first where main fails, asserting verdicts rather than chain views:
- **#147 class:** P1 and P2; M1 in Astra's and Neon's sequences (Neon's: `accept(350,10)` is `Ok`, `region_move(401,10)` moves to 405); the second Stop over a stopped short tail (`0/10200` with `10200/10` joined, `halt(200,10205)`, `end_finite(10200)`, `halt(205,10210)`: one ended region `[0,10205)` and no Stop region, so 10205 is free and 10204 is not; Sol, Neon); Neon M3a and M3b; the patch's guard tests, adapted (no `chains_view`, no debug panic, its two ledger assertions on a halted booking dropped).
- **Stated rules:**
  - The §3 traces with their rule column, A1 also on the Mock (`o1_mock_i147_…` becomes a refusal). For T6 the verdict is `Err(SwitchRefusal::NoPlayingRepeat)`; main does not give it, so no test probes main for it (Sol #19).
  - Neon plan M1's pruned drop and a drop with a wrong length (§3).
  - `end_finite` on a repeat; a move into an ended region; the one-chain rollback.

**Existing assertions that change.** I found them with an awk pass over `tests/staging.rs` and `tests/booked_bytes.rs` for any drop, move, `end_finite`, close or `complete_configure` after a halt, plus a read of every repeat-abandon test.
- `txbook_a_finite_abandon_after_a_halt_changes_nothing` (:1644): `" ERR@100 ok@125"` becomes `" ERR@100 ok@114"`. Round 6 made the same change; its second change came from the patch's debug panic, which A does not adopt [V b1-dispositions.md:44].
- `txbook_abandon_sets_the_repeat_s_front_to_its_footprint_even_when_a_stop_cut_it_lower` (:1589): R keeps the Stop's 7, so 14 becomes free. Rename it for the rule it now pins.
- **Unchanged by trace [I]:** P10's abandon rows (:1519), P12 (:1574), c2's abandon after a Stop (:2768), `n99_p6`, `txbook_configured_…`, the three `rm_41_*` tests.
- **The branch's tests (revision 3) [I]:** `rm_15_a_second_halt_cancels_the_new_repeat_…`, `o1_mock_i147_…` (A1) and `rm_37_t1_…` (T1) flip; `rm_37_t5b_…` keeps its verdicts but its view becomes `[(0,110)]`; `rm_37_t3p_…` becomes `[(100,144)]` (O1).

**Mutation rows**, each named with its killing test: a kept chain is not converted (P1); a later halt loses its `min` (Neon M3a); the floor is ignored at a later halt (Neon M3b); `ended` is left out of the region helper (`accept` at a stopped chain) or the hand-over term (`…frozen_chain_that_may_have_been_handed…`); `later` drops ended regions (`…abandon_below_a_later_frozen_chain…`); `apply`'s no-halt branch also runs under a halt (T6, A1, T1); `Cancelled` is missing (T3); the repeat at the boundary is kept (T7); the restart ignores `head_end()` (wrong-length drop) or `old + len` (Neon plan M1); `end_finite` does not skip repeats; the ended-held move is not refused; the rollback restores at the wrong index. Re-anchor the rows in `halt_at`, `end_finite`, `remove_head`, `move_head`, `prune`, `apply` and `abandon`. Each existing row whose anchor A removes or whose kill A changes gets a disposition (Neon plan M5: E2A2B-04, C2-33/35/42/44, N99-03 and N99-12 among them).

**Provider level.** The shadow covers the suites. Add one FakeDevice test for M1 with `FakeFault::StalledSend`, as `tx/tests/e2a.rs:299–317` does for a zero-sample first send (Neon, Sol; not re-read here).

## 9. What the choice makes impossible later

- A booking a halt reached cannot be resumed, split, moved or joined. A move books it anew.
- The record cannot tell which bookings an ended region held, which repeat an abandon ended, or, under a halt, which repeat a switch replaced. A later rule that needs repeat ownership after a halt, as F3 did, must have the caller or `switch` name the repeat (Astra; §5).
- A later halt cannot re-derive a short head's front from its pieces: the floor is fixed. What a halted booking actually played cannot be read from the record either (Fable).
- A Stop at a future instant, or a halt-heavy workload, ends many bookings into a list scanned linearly, as today's chains are. Fast reads then need B's index over ended regions (Fable, Neon).
- Decreasing bounds (a per-Stop or shrinking window) are handled conservatively, not exactly: ended regions keep their floor, and a switch's outcome follows its first halt.
- Identity by start after a halt stays a Provider guard (Fable S2: `halt_wins` at tx.rs:1307; Replay at replay/tx.rs:857).

## 10. Staging

**Step A (#147) is risky:** it changes a lifecycle (a booking's end at a halt) and an identity (which repeat a switch replaces). The implementer writes a test plan and Sol reviews it (Neon beside it when the window allows); the code lands with the shadow, the differential, the named regressions and `check()`; Astra reviews at the step's end (Neon too if the window allows). It is one sub-step: `staging.rs` and its tests, the shadow feature in `ezsdr-radio`'s `Cargo.toml` with its gate command (§8), the mutation rows, and RM-15's sentence with its Test line. It changes no Provider code.

**Step B (#146)** gets its own step 0 after A lands (§7).

## 11. For the owner and the orchestrator; what was not checked

**Owner (revision 3).** One question, on the span a switched waveform plays after a Stop up to the Stop's bound. Under the rule it keeps the kind the Stop gave the old repeat, and a second Stop does not change it. Two verdicts on a timed `SendAsapAndFlag` burst there change:
- **A1:** after a second Stop before `b`, the burst is refused, as after one Stop; main moves it past `B` with `TIME_ERROR`. The Mock reaches this with two Stops (`o1_mock_i147` pins main's verdict).
- **T1:** when the switch's receipt and the Stop fall on the repeat's first sample, the burst moves past `B`; main refuses it.

The UHD gives the rule's verdicts on main except at those coincidences [I]. Recommendation: accept. Keeping main's verdicts needs the geometry the three strikes are about (§5). Otherwise the #147 correction the owner accepted now includes M1 and N1, and RM-15's sentence changes as in §6.

**Orchestrator** (decided here; each can be reversed): F3 dropped rather than targeted; `apply` reading no ended region and, under a halt, adding none; `remove_head`'s clamp without a debug assert; the Stop region kept out of the accepted-region helper; the floor-respecting rule every halt applies to ended regions; the shadow as an opt-in run that stops at a record's first #147-class raise; the one-chain rollback in A; `arm`'s debug assert; the `join_by` check deferred to B.

**Not checked:** M1 on the FakeDevice; Replay's halt instants (the shadow measures them); the frozen patch's tests under the revised rules [I]; the shadow wrapper's size; all of B. Traces were worked by hand (revision 3's against `staging/old.rs` and the branch at 18d8de53), not probed. Replay was checked only for refusing switches [V provider/control.rs:654–657]. Not checked: the Mock's payload cut at T1's coincidence, and whether a UHD halt's `t` can fall below a switch's receipt sample. Cargo's feature unification (Neon) and the `--features ezsdr-radio/shadow` form were not tried.

**Possible separate defects [I].**
- `first_free` skips a join point that its scan does not land on [V by reading :1449–1456, :1876–1884; not run]. So an untimed burst placed from inside a long chain starts at the chain's front, not at its join.
- Prune's thinning of `joined` also reaches `short_head` and `own_fronts`, which read `joined` as complete [by reading :189–211, :1516–1519]. A halt after it can read a passed short head as long and cap it below its own front. This is Neon plan M1's mechanism. No Provider sequence for it was traced; A keeps today's computation.

## Revision 1 (2026-12-13): dispositions of the design reviews

| # | Finding (source) | Disposition |
|---|---|---|
| 1 | F3 raises an earlier stopped repeat when the abandoned one starts at the cursor; the UHD reaches it through a zero-sample first send (Astra M1 = Neon M1) | Adopted. F3 is dropped after a trace (§3, `abandon`) and the `repeat` field is gone. M1 is a named regression in both reviewers' sequences. |
| 2 | F3 is the one raise: name a sequence that needs it, or drop it (Fable m2) | Adopted. No Provider sequence needs it (tx.rs:484–485, control.rs:398). One pinned test changes (§8). |
| 3–4 | A pending switch restores coverage a later halt removed (Astra M2); `front == MAX` is not halt provenance (Neon M2b, Fable m1) | Adopted; since revision 3 a switch under a halt adds nothing, and T6's later switch is refused. |
| 5 | Two chains at one start: a switch applied after its repeat left (Fable M2 = Astra M3) | Adopted. With no predecessor the switch settles `Cancelled`; the precondition is in the docs and `check()` asserts it. |
| 6 | Two chains at one start: a switch at its repeat's own start on the Mock's `ideal` profile (Neon M2a) | Adopted. A repeat at the boundary is replaced whole; verdicts are unchanged [I]. |
| 7 | `remove_head` trusts `old + len` (Fable M2, Neon minor 2) | Adopted. The head leaves whole at `head_end()`, with a `debug_assert!`. |
| 8 | A second halt that cancels an ended region raises it or cuts it below its floor (Neon M3) | Adopted. Every halt applies the floor-respecting `min` to every ended region outside `later` (§3). No in-grammar change (§6). |
| 9 | "Nothing else changes" is proved only against a hand-written grammar (Fable M1) | Adopted. A shadow oracle runs over the Provider suites, with a #147 classifier and counters for the grammar's assumptions (§8). |
| 10 | An abandon below a queued Stop's `t`: the fixed floor vs main's recompute (Fable M1) | Decided. It cannot arise in grammar (§6) [I]; the shadow counts it; out of grammar, A is conservative by at most `g`. |
| 11 | Replay halts at `close_at`, so "`t` never decreases" was not traced (Fable M1) | Measured by the shadow in the Replay suites. A's rule for ended regions is safe either way. |
| 12 | The differential cannot see F3 (main shares it) or the out-of-grammar rules. Compare `region_move`, `Handed` against `Booking`, the Stop region apart, settlements, pending state, the ledger, `until` and `continuation_open` (Astra, Neon, Fable §5) | Adopted. Named regressions with stated verdicts, the never-rises property and the probe set (§8). |
| 13–14 | §2's uncertain-close path does not exist (Astra); `cancel_all` keeps an issued open booking, which `stop_now` ends without an abandon (Fable m5) | Adopted. The path is removed and M1 is the UHD path (§2). |
| 15–16 | `end_finite`'s guard should be a `debug_assert!` (Fable m3); it splits a live repeat (Neon minor 3) | Adopted. `arm` also debug-asserts `gap ≥ CLOSE_GAP`, so Neon M4's `arm(0)` is refused; repeats are skipped. |
| 17 | `join_by` must be non-decreasing: a debug check and an i128 midpoint (Fable m4, Neon minor 1) | Split. A documents the precondition. The check goes to B, the first code that relies on it, since A reads `join_by` only at single samples (W8). |
| 18–19 | `move_head`'s rollback copies too much (Neon minor 4; Astra M4); "ended regions are few" was unproven: one abandon can end 50 000 (Fable m7, Neon M5) | A restores only the head's chain, at O(P_head), and scans no more than today (§3). The survivor fronts on repeated moves (W7) and an index over ended regions (W6) go to B; the claim is withdrawn. |
| 20–21 | What the choice makes impossible later (Fable §6, Astra, Neon); B1's map needs unique starts (Fable M2) | A's items are in §9, B's in §7; A's `check()` asserts unique starts. |
| 22–23 | B1/B2: the overhang `D`, re-arming, prune of a P3 nest, one overlap spoiling a run, short gaps, quadratic workloads (Fable M3, §4; Astra M4; Neon M4, M5); `PartialEq` over a map (Fable m6) | Deferred. §7 gives the three options and workloads W1–W8; B's own step 0 decides. A keeps the `Vec`. |
| 24 | After a halt, identity by start stays a Provider guard (Fable S2) | Unchanged; noted in §9. |

## Revision 2 (2026-12-13): dispositions of the test-plan reviews

| # | Finding (source) | Disposition |
|---|---|---|
| 1–3 | `apply` cannot tell a finite ended region from a dropped repeat (Neon plan M2, Sol M2); `t == r.start == b` settled `Cancelled` where main applies (Neon plan M2); the empty new repeat is untested (the #15 gap) | Adopted: `apply` reads no ended region; with no halt it ends the one live repeat chain at or before `b`; settlement decides the outcome as today, and `Cancelled` stays only for a switch no halt reached (T3). Revision 2's `[b, reach)` under a halt is replaced by revision 3's rule. |
| 4 | `remove_head` at `head_end()` with `debug_assert!(old + len == head_end)` breaks pruned chains, and the assert leaves the release rule untested (Neon plan M1, Sol) | Adopted. The restart is `min(old + len, head_end())`, with no assert (§3). Supersedes revision 1's row 7. |
| 5–7 | Sol's #6, #10 and #19 (Neon on #6) | #6 and #10: the design was right; §8 states #6's verdict (`[0,10205)`, no Stop region, `accept(10209,5)` is `Ok`), and principle 4 that a new head's own start counts (staging.rs:1411–1413). #19: §8 names `NoPlayingRepeat` for T6 and says that main differs. |
| 8 | One helper that includes the Stop region breaks `region_move` and `Handed` (Neon plan M3, Sol M3) | Adopted; revision 1's text was wrong. The helper covers accepted regions only, and the Stop region keeps its two readers (§3 table, with both reviewers' cases). |
| 9 | A dev-dependency feature leaks the shadow into `ezsdr-radio`'s own tests under `cargo test --workspace`; the private `clip_piece` is missing (Neon plan M4) | Adopted. The shadow is an opt-in gate command, and the wrapper forwards every called method (§8). |
| 10 | M1's divergence persists after the call that raised (Sol, Neon) | Adopted. The comparison stops at a record's first #147-class raise and lists the test; the M1 test opts out (§8). Sol's alternative, tracking the excess coverage across calls, is rejected as more code for an expected count of zero. |
| 11–13 | Probe and differential gaps (horizons, `join_by`, the byte bound, `settle_unresolved`, `cancel_switch`, `close`, the untimed moves); existing mutation rows (Neon plan M5); the plan's assertions, kill gaps, paths, resolver 3, `StalledSend` (Neon, Sol) | The gaps are adopted (§8), and §8 asks a disposition of each row. The rest belongs to the plan, apart from §8's FakeDevice note. |
| 14 | New [I]: prune's thinning also reaches `short_head` and `own_fronts` | Noted in §11 as a possible separate defect, with Neon plan M1's mechanism. A does not change it. |

## Revision 3 (2026-12-13): the switch under a halt, after the code review

| # | Finding (source) | Disposition |
|---|---|---|
| 1 | Five majors and minors of one mechanism: the geometry a switch adds when it settles under a halt (`Ended.new_repeat`, `Halted.reach`, `[b, reach)`, the head or join-at-`b` start; three-strikes note in `code-dispositions.md`) | Adopted: under a halt the switch settles its outcome only and adds, cuts and removes no region (§0, §3). `Halted.reach`, `Ended.new_repeat` and `Ended.repeat` are deleted, with `apply`'s halted branch and `halt_at`'s two `new_repeat` lines. The tests that flip or change shape, and the mutation rows, are in §8. |
| 2 | Astra M1: a second Mock Stop before `b` (`region_move(100,10)`); T1 under the rule | A1: main moves the burst, the rule refuses it, as after one Stop and as on the UHD. T1: main refuses, the rule moves. Of T1–T9 only T1 changes in grammar. Owner question (§11). |
| 3 | Astra M2: a repeat booked after two halts | It stays live, so `first_free(100)` is `None`. Out of grammar (A2). |
| 4 | Neon M1 and its abandon twin | `[B₁, B₂)` is free, #147's class (N1); `[102,105)` is free, out of grammar (N1′). |
| 5 | Neon M4a–c, Opus m1: a dropped playing repeat | No region at `b`; `check()` holds; out of grammar (N4a–c, O1). |