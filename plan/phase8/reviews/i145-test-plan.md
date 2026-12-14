# #145 — test plan (AGENTS §9 step 2), revision 1

Tree `~/local_work/Ez-SDRv4-i145`, branch `work/i145` at `main` 721d48ed. Design: `design.md` Rev. 1 + `owner-decisions.md` (O1, O2 revised, O3). Read only; nothing was run. VERIFIED = read at the cited line; INFERRED = reasoning. `M` = `crates/ezsdr-mock-radio/src/lib.rs`, `T` = `crates/ezsdr-radio/src/timeline.rs`, `U` = `crates/ezsdr-radio-uhd/src/provider/`.

## Revision 1 (dispositions of Sol 6.2 and Neon, `plan-dispositions.md`)
1. Staging: S1 stays ONE sub-step (timeline + UHD rows land together; over the line target, flagged in §1); no interim hand-back list.
2. Reference model rewritten: independent of `Line`, cumulative, exact identities, transmit hands back nothing, prunes only at legal boundaries (§3 S1.1).
3. S2.5 / I145-7: start with `e(start) < now`, configure refusal armed, observed on the retained item's `refused`, the Action id and the segment's absence (§4).
4. S2.1: the cancelling Stop lies in `e(start) <= e(stop) < origin`.
5. New S2.12: growth while uhd-rx holds a segment is time-bounded; a flood of Stops while parked, one idle `begin` returns the line to the constant; UR-17 text carries the sentence.
6. I145-11 gets Neon's sequence (new S2.13); J51's filter is updated when its test is replaced.
7. Rigs: S2.8 seeds a live line; S2.6 and S2.9 use a real `Rx` owner parked outside the streams lock.
8. Mock tail: S3.4 and S3.7 dropped; I145-12 and I145-14 dropped as equivalent (§6, with the reason); S3.4' (stored cut after hand-back, overflow fault and `stop_at`) kept as a regression, not a killer.
9. O3 is an abort after the origin, before the first sample; a loss in that window is tested and reported; a cut at or before the origin checked on both (§5).
10. S2.C tests `turn()` with a held stream and `begin()` under `Holder::Owner`.
11. I145-18 replaced by `slot.is_kept()` and the `rows[idx]` update.
12. Minors: S1.7 `[4]`; S1.10 parser and `ended_at - t0`; S3.5 intermediate step; FakeClock advanced in S1.7/S2.1-3; `control.rs:1085` only (`:1893` asserts a receive Stop); S2.11 starts stopped; `tx:s<k>` rows asserted; `pruned` kept as `items.len() < w.booked`; differential checks duplicates, sequence and end; lock note (S1.6b); I145-13 and I145-15 drives.

## 0. Premises on today's main
Every `path:line` of design §1, §4, §9 holds on 721d48ed except two one-line moves (`finish_locked`'s prune is `U/rx.rs:402`; the Mock settle loop `M:2618-2620`). #147 touched `staging.rs` only. **No design premise fails.** RM-43 is free (`grep` of design, tools, KNOWN_LIMITATIONS finds none). Additions: the differential reads `final_plan` for `dropped` and `items.len() < w.booked` for `pruned` (`rx/differential.rs:1274,1280`); the Mock hook is `MockRadio::retained()` (`M:592`, `#[doc(hidden)]`, tx only; S3 extends `Retained`); `control_ran` (`U/mod.rs:942`) moves with the record in S2.

**Against the dispositions (code check):** (a) disposition 8's overflow-fault case cannot kill anything: after the hand-back `made` returns no segment, `rx_runs` is false, and an unpruned line gives `cut.is_none()` false too; the outcome is equal, so it stays a regression only. (b) `rx_cut`'s `Some(0)` fallback (`M:1575-1578`) is equivalent behind I145-13's `ended` guard: both callers (`M:717,991`) compare `cut <= next`/`next < cut`, and every sample below a Stop's cut is delivered in the step that booked it (Stop at `e = u`), so `next >= cut`. (c) Disposition 9 is right: a loss is `abort: false` (`U/core.rs:1221`), `cut` is `sample_at_or_after(e) >= 1` after the origin (`T:480`); only abort (`delivered: Some(0)`) gives 0.

## 1. Data change and files (target ~1 500 lines per sub-step)
- **S1** (not risky alone; ~1 800 lines with the 30 call-site rewrites: over the target, no smaller green split exists without a throwaway consumer; if the orchestrator wants a split, cut the helper rewrites into a second run on the same commit). `T`: `prune` hands back and drains, `Lines::prune_stream` returns it, `Line::names`. UHD: `Records.segments` + its `record_bound` entry, rows pushed in `Streams::prune` (still triggered by `finish_locked`), no prune after `self.ended`, `Streams::record` pushes live plans (tx too) as rows, `plan` row gone. Helpers: `parity.rs uhd_plan`, `fake.rs plan_row/plan_stream`, `mod.rs assert_one_plan_row`, the differential oracle. Spec: RM-25, RM-43, UR-30, KL-46.
- **S2** (risky, ~1 000 lines): idle prune in `begin` (finish_locked prune deleted), record after the receive join, configs after `book` and by `Line::names`, transmit Stop not booked. UR-17 (adds: "while uhd-rx holds a segment its line also keeps the commands received meanwhile; the next idle turn prunes them"), UR-25, UR-26, UR-30 (instant), UR §6.
- **S3** (risky, independent, ~700 lines): `Rx.cut`, step-end prune, snapshots by `Line::names`, kept-row index, `Retained` rx fields. MR-25, MR-27.

## 2. Discipline
Pure part: `Line::prune` gets an independent model and randomized sequences. Threads/FakeDevice only for wiring, the streams lock, the record's instant, `Provider::stop` ordering. Counts are items and rows, never times (`mech:wall-clock-test-oracle`): idle prunes are driven by `begin()`/`turn()` calls and the FakeClock, never by waiting. "Constant" = `<= 3`.

## 3. S1
**S1.1 `rm_26_a_pruned_line_plans_as_one_that_keeps_every_item`** (`crates/ezsdr-radio/tests/timeline.rs:262`; 1 000 seeds, both directions, refusals). A ~40-line pure model, no `Line` calls: for a receive line it walks the booked items sorted by `(e, seq)` with `e < b` over state `{on, over, running: Option<by>}` using `replay`'s rules (`T:416-446`: Stop while on ends the running segment; Start while off begins one; End ends it and stops; a refused start's segment is not output), giving the cumulative expected `by` list of segments ended; ids absent from `full.plan` (cut at or before the origin, refused) are dropped; origins and cuts are not recomputed, they come from `full.plan` (the exact-identity check is `by`, origin, cut of each returned segment against `full.plan`'s entry). **A transmit line's model is `[]`**: `replay` only sets `ended` for a Tx End (`T:430`), `cut` runs only in `finish`. Prunes only at boundaries RM-25 allows (`before <=` the `e` of every item still to be booked or refused): at the previous item's `ready`, then at the item's own `ready`, then the same boundary again (an empty second hand-back); never past a later booking. After every prune, booking and refusal assert `history == expected` (cumulative), `history ++ pruned.plan == full.plan`, every returned segment `cut.is_some()`, `pruned.plan.len() <= pruned.items.len() + 1`, and legal `made` queries (`t >= last boundary`) equal on both lines. Fails: no drain, over/under drain, `[]`, the running segment handed back, a double hand-back, a wrong split (the model).
**S1.2** `rm_25_a_pruned_line_with_a_refused_segment_…` (`:712`): the same two asserts at its prune points (P1063).
**S1.3** `rm_26_a_pruned_line_keeps_few_items` (`:321`): `plan.len() <= 2` in the loop; after `prune(i64::MAX)` 10 000 hand-backs in strictly increasing origin and one segment left. `rm_26_a_line_pruned_at_an_item_s_instant_keeps_it` (`:295`): hand-back `[]` (J56).
**S1.5 UHD rows** (`crates/ezsdr-radio-uhd/tests/fake.rs`, `ur_30_the_segments_name_every_stream_at_the_stop`; Manifest only): (a) three restarts and a stop: rows with `direction`, `stream`, `sequence`, `origin`, `ended_at` (TimePoints), `channels`, `ticks_per_sample`; no `plan` row; origin order; `[]` when empty; **`tx:s<k>` rows asserted** (`ended_at: null` for an uncut clock, `== origin` for one cut at or before it) so `Streams::record` cannot skip `Dir::Tx`. (b) `record_rows_per_kind = 2`, five restarts on two streams: first 2 kept each, `omitted.segments.rx:s0 == 4`, `rx:s1 == 4`. (c) a start refused before uhd-control: `segments: []`. (d) a loss then stop: rows cut at the loss, once. (e) `mod.rs` `ur_16_…writes_the_segments_once` (renamed from `…second_plan_row`, `:2329`).
**S1.6** in-crate: (a) `Streams::prune` after `end` pushes nothing, line unchanged (I145-4). (b) lock note: `Streams::prune(&mut self, core, …)` and `record` take the guarded value, so the push to `rec.segments` happens while `streams` is held (`streams -> rec`); a one-line comment on both, no extra test.
**S1.7** `ur_17_an_ended_segment_…` (`rx.rs:5239`) converted: FakeClock advanced past each round; items `[4, 5]`, **configs `[4]`** in S2 (S1: today's retain), `planned()` holds the last segment only, `rec.segments` has the first two rows in origin order with their `by` and channels.
**S1.8** helper rewrites, existing tests stay green; one shared parser (`parity.rs`) reads both Providers' `segments`, **allows** the expected omissions and compares `ended_at - t0` (no `plan` kind in `core/records.rs:246`).
**S1.9** differential (`rx/differential.rs:1237,1274,1280`): `final_plan` = `rec.segments` so far ++ live plan; `dropped` uses it; assert no `segments` omission, **no duplicate origins, and each row's `sequence` and `ended_at` equal the oracle's**, not only origins; `pruned` stays `items.len() < w.booked`.
**S1.10** `vh_8_the_same_first_segments_and_omissions_at_n_2` (`parity.rs`): both Providers, N = 2, five restarts, orderly stop: same first rows, same omissions; away from O3.

## 4. S2 (in-crate unless named; owner driven by `begin()`/`turn()` and the FakeClock)
1. **cancelled restarts** (`rx.rs`): 1 000 × (`Stop(t)` → `start_rx` `e = t + 50 ms` → `Stop` at `e(start) <= e(stop) < origin`), FakeClock advanced past each `e`, `begin()` between rounds: `items`, `configs`, `plan` `<= 3`; no row for a cancelled segment. Fails: prune left in `finish_locked`, boundary, configs kept.
2. **refused restarts**: 1 000 with a configure refusal armed, clock advanced: same bounds, no row, each refusal finds its item.
3. **stopped-stream Stops** (10 000) and a channel-less linked stream (1 000 starts/Stops): same bounds, clock advanced.
4. **`control.rs` extending `:2110-2120`**: 1 000 `start_rx` on an unlinked stream and `at = i64::MAX`: `configs.is_empty()` (I145-9).
5. **`ur_17_a_refused_start_still_finds_its_item`**: stop stream 0, book `start_rx` (id A) at `e = t1`, idle owner; advance FakeClock to `now = t1 + 5 ms > e`; arm a configure refusal; `begin()`. Under `now`-only the item is folded first and `streams.refuse` returns false. Assert: the retained item has `refused == true`, the rejection names Action A, the segment is in neither `plan` nor `rec.segments`. (`planned().refused` is not usable: a refused segment is absent from the plan.) A second case, start at `e > now`, passes under both boundaries and is not the killer.
6. **`ur_30_a_refusal_while_the_stop_joins_is_in_the_record`** (`mod.rs`, real `Rx` owner): the owner claims the start and parks in configure outside the streams lock (`Core::probe("apply", …)`, `core.rs:1339`); `Provider::stop(Orderly)` books its end after the origin; the owner is released during the receive join and the configure fails: no row, at N = k and N = k + 1; omission counts exact. Seed live lines (§8 rig note).
7. refusal before the end: no row; the next segment's row present.
8. **`ur_26_the_stages_enqueue_and_decide_in_order`** (`mod.rs:2749`): `stage_rig()` has no lines (`prepared_rig(2, 2)`), so seed a live line per stream first; at the first transmit send no live row is there; after `stop` returns all are. Replaces `rows(&core,"plan")` at `:2760,2765`.
9. **detached owner** (`mod.rs`, real `Rx`, parked, `JoinHook`): released after the record: rows once; a refusal after the record leaves its row (the stated exception); `Streams::prune` after the end pushes nothing.
10. **transmit Stops** (`control.rs:1085` only; `:1893` asserts a receive Stop and stays): 1 000: the line holds `<= 1` item; `tx_stop_applied` rows and `stats.tx_stops_applied` equal today's; `sequence` an order (I145-10). `ur_34_…` loses its line-item assert, keeps the wait-exit asserts.
11. **start in flight at a loss**: stream **stopped first**; a `start_rx` past the loop's check (`control.rs:393-398`), then the loss: at most one item after it.
12. **growth while held** (new, disposition 5): park uhd-rx in a device call holding a segment, book a flood of redundant Stops (1 000, advancing ticks); the line grows (asserted `> 3`, documenting the time-bound); release; one idle `begin()`: `items <= 3`. Fails: an idle prune that skips a line holding commands from the tail.
13. **I145-11's sequence** (new): `Stop(t1)`, `start_rx` `e = t1 + 50 ms`, `Stop(t1 + 10 ms)` cancelling it, `begin()` at `t1 + 20 ms`: the start is still an item (`50 ms >= 20 ms`) but no planned segment names it: `!configs.contains_key(&seq)`. Fails: retention by kept item. J51's filter moves to this test.
**S2.A** `i148_d2_…records_nothing` (`replay/owner_tests.rs:4795`): count narrows to the receive line.
**S2.C** `turn()` with `stream.is_some()` leaves `items` unchanged over 100 calls; `begin()` while another holder has `Holder::Owner` returns before reading the plan (nothing pruned). (`begin()` does not check `stream`, `turn()` does, `rx.rs:255`.)
**S2.D** differential over the existing sequences: `calls`, `dropped`, `refused`, `clocks`, `blocks` unchanged.

## 5. O3 (one test per Provider; parity stays away)
O3's difference is **`Provider::stop(Abort)` after the origin and before the first sample** (abort: `delivered: Some(0)`, cut 0, `T:480`). Fixture on each rig: advance strictly past the origin with zero blocks published; assert the precondition (Mock: the layout row exists before the abort; UHD: the `rx_segment` begin row), then abort.
- **Mock** (`mock_channel/segments.rs`, `mr_27_an_abort_before_the_first_sample_keeps_its_row`): row with `ended_at == origin`; `rx_stops_applied` counts it once; no clock record.
- **UHD** (`fake.rs`, `ur_30_an_abort_before_the_first_sample_has_no_segments_row`): no row, `rx_segment` present, nothing omitted.
- **Also tested and reported to the orchestrator** (RM-43 states them; back to the owner only if a new difference): (i) a **loss** in the same window: UHD's loss is `abort: false`, the cut is positive, a row exists (VERIFIED by reading); Mock's loss sets `losing` so `rx_stops_applied == 0`; each test writes what the row says; (ii) any Stop/End with `e <= origin`: both drop to cut 0; Mock keeps its begin row, UHD none.

## 6. S3 (observation: `Retained` extended with `rx_items`, `rx_plan`, `snapshots`; Manifest rows; `clocks`)
1. `mr_25_a_restarted_receive_line_stays_small`: 10 000 restarts: all three `<= 3`; rows are the first N, rows + omitted == 10 001.
2. cancelled restarts, Stops of a stopped stream, an unlinked and a channel-less stream: same bounds.
3. `mr_25_each_restart_applies_one_stop_and_ends_at_its_cut`: three restarts with a later idle step after each (the cut drained): `rx_stops_applied == 3`, each `ended_at` the cut's instant. Fails: I145-13 (a re-settled handed-back segment counts and ends a second time). If the implementer finds I145-13 survives, drop it as equivalent with the reason.
3'. regression: Stop at `u1`, a later step hands the segment back, then (a) an overflow fault in a later step, (b) `rx_begin` of the next restart and `stop_at`: outcomes equal an unpruned run (`rm_26_the_timeline_against_mockradio` is the differential). Not a killer (§0 a, b).
5. `mr_34_a_restart_whose_lead_spans_a_step_keeps_its_snapshot`: steps with `e(start) < u2 < origin` so the start is folded at `u2`'s end before `rx_begin` runs at `u3`; the row's `values` and the channel model's frequency are the snapshot's. Fails: I145-15.
6. unchanged and green: `rm_26_the_timeline_against_mockradio` (`tests/timeline.rs:227`), MR-18, MR-21, MR-25, MR-34, VH-8.
**Dropped:** S3.4 and S3.7: a Mock Stop is booked at `e = u`, so every sample below its cut is delivered in that step; no tail crosses a step. I145-12 (prune before `rx_settle`) is equivalent (the prune folds `e < u`, already settled in an earlier step); I145-14 (`rx_cut` ignoring `Rx.cut`) is equivalent behind the `ended` guard (§0 b).

## 7. Hardware audit (design §7's search re-run)
`grep -n '"plan"' crates/ezsdr-radio-uhd/tests/hardware.rs` finds none; `stats.rx_segments` is read only by tests (`segments.rs:1267` its own rows, `tx/tests/e3.rs` fixtures). `#[ignore]` tests: `hardware.rs` (107), `infra_fixtures`, `uhd_reactor.rs`, `hardware_reactor.rs`, `governance.rs`, `parity.rs`, `capture_*`.
| Test | Reads | Verdict |
|---|---|---|
| `hardware.rs` B3 `:114`, B5 `:163`, B9 `:1277` | prints `timing` section | still right |
| `:2144-2193` | `timing` rows `rx_stop_untimed`, `rx_segment`, `stop` | still right (kept) |
| `:2256`, `:2365` | `timing` rows by `what` | still right |
| tests of transmit Stops | `tx_stop_applied`, `stats.tx_stops_applied` | still right (applied in the same cases) |
| `uhd_reactor.rs`, `hardware_reactor.rs` | no `plan`/`segments` | still right |
No hardware expectation reads `plan` or the prune rule; no rehearsal owed. `sequence` values shift: cannot tell for scripts outside the repo (`grep -rn '"plan"' python bench plan` finds none).

## 8. Spec text, refusals, prohibitions, rigs
| Rule | Sub-step |
|---|---|
| RM-25, RM-43 (new; O3's wording per §5) | S1 |
| UR-30 (rows, bound list, `rx_segments` = restarts), KL-46 | S1; UR-30 instant: S2 |
| UR-17 (incl. the held-segment sentence), UR-25, UR-26, UR §6 row | S2 |
| MR-25, MR-27 | S3 |
`rules.py --base <step start>` after spec or anchor edits. No refusal added or reworded (a transmit Stop's `booked` was always true); no EA-16 check owed; no version bump or changelog entry.
Prohibitions: no test reads `Line.plan`/`planned()` to say what a Provider did (`mech:planned-state-read-as-actual`); every new list is bounded by RM-42 or a prune (`mech:per-run-list-unbounded`); no time assertions.
Rig note: `stage_rig()` (`mod.rs:2479`) has dummy gated threads and no lines: use it only for ordering (S2.8, seeded); S2.6 and S2.9 build a real `Rx` over a `FakeDevice` and park it with the probe.

## 9. Mutation rows (`I145-`; run by the orchestrator through `remote_mutate.py`; anchors fixed at implementation, each matching once after `cargo fmt`)
| Id | Anchor and mutation | Killer |
|---|---|---|
| 1 | `T` `prune`: `self.plan.drain(..handed.len())` removed | S1.1, S1.3 |
| 2 | `T` `prune` returns `Vec::new()` | S1.1, S1.7 |
| 3 | `T` `retain(|item| item.e >= before)` → `>` | S1.3 (J56) |
| 4 | `U/core.rs` `Streams::prune` end guard removed | S1.6a, S2.9 |
| 5 | `Streams::prune` row push removed | S1.5a, S1.7, S1.10 |
| 6 | `Streams::record` live-plan push removed (or tx only) | S1.5a, S1.5d |
| 7 | `U/rx.rs` `begin` boundary `min(now, e(next.by))` → `now` | S2.5 |
| 8 | `Provider::stop` record before the receive join | S2.6, S2.8 |
| 9 | `control.rs` `configs.insert` before `book` | S2.4 |
| 10 | transmit Stop booked again | S2.10 |
| 11 | `configs.retain` by kept item, not `Line::names` | S2.13 |
| 13 | `M` `rx_settle` `Rx.cut` guard removed | S3.3 (see its caveat) |
| 15 | `M` snapshots retained by kept item | S3.5 |
| 16 | `M` step-end prune removed | S3.1, S3.2 |
| 17 | `U/rx.rs` `begin`'s prune call removed | S2.1-3, S2.12 |
| 18 | `M` `slot.is_kept()` ignored (an omitted segment's index stored) / the `rows[idx]` update skipped | S3.1 (row N-1's `ended_at` not overwritten), S3.3 |
Dropped as equivalent: 12 and 14 (§6). J49 retired at S2 (its anchor is deleted; 17 replaces it); J51 re-anchored with 11 and its filter set to S2.13; P503 removed (10 replaces it); J48, J56, P1063, N47S3-18 kept.

## 10. Commands (foreground, from the worktree)
`~/.cache/ezsdr-fixes/tools/simq --host sim03 python3 plan/maintenance/tools/remote/rdev.py --host sim03 -- cargo test -p <crate> --test <bin>`: `ezsdr-radio --test timeline`; `ezsdr-radio-uhd --lib` and `--test fake`; `ezsdr-mock-radio`; `ezsdr-acceptance --test parity`. `cargo fmt --all` before reporting.

## 11. Not checked
No build, no run. The Mock's abort-before-first-sample drive, the configure-refusal `FakeFault`, and the model's refused-running handling are found on the rigs (each test asserts its own precondition). I145-13's killability is unconfirmed (§6.3). That no thread takes `rec` before `streams` is design §12; S2.6 and S2.9 exercise it.

## Revision 2 (S1 as built, folded from "After Revision 1" and the narrow re-check)
- S1.1: `made` is asked only for segments left in `pruned.plan` (never a handed-back one), at the boundary and 7 ms after it.
- I145-4 / S1.6a: `ur_17_nothing_is_pruned_once_the_run_has_ended` books an item after the `End` and prunes at it (a boundary past the End).
- O3 / RM-43: two cases only (`Provider::stop(Abort)` after the origin before the first sample; `Provider::stop` at exactly the origin after Mock began the segment); a cut booked before Mock began the segment has no row in either. S1 pins the UHD half (`ur_30_an_abort_before_the_first_sample_leaves_no_segments_row`); the Mock half is S3's.
- S1 adds no `Line::names` (S2's retention rule) and renames no test (a rename needs `rules.py --renames`): `ur_30_the_plan_names_every_stream_at_the_stop` and `ur_16_…_second_plan_row` keep their names, their bodies read `segments`.
- Mutation rows built for S1: I145-1 (no drain), 2 (nothing handed back), 3 (`>` at the boundary), 4 (no end guard), 5 (hand-backs not recorded), 6 (live plan not recorded), 7 (omissions not counted), 8 (`ended_at` null), 9 (transmit not recorded); S2's and S3's rows (the plan's 7-18 list) take the numbers from I145-10 on.

