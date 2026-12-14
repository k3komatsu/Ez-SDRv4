# #146 (= #147 step B) — step 0 design brief (orchestrator, 2026-12-13)

You draft the design (AGENTS §9 step 0, workflow-ops §3 "Step 0"), read-only. Tree to read: `~/local_work/Ez-SDRv4` (branch `work/i146b`: `main` 721d48ed's record plus B0's oracle). Write `design.md` in `~/.cache/ezsdr-fixes/2026-12-13-i146/` (bash heredoc if Write is refused). Do not edit, build, format or commit anything in any tree. Lane 2 works in `~/local_work/Ez-SDRv4-i145`: do not touch it.

## Problem
`gh issue view 146 --comments`. The shared booking record `Record` (`crates/ezsdr-radio/src/staging.rs`, aliased `Bookings`; both Providers hold one per transmit stream, the UHD Module under the streams lock uhd-tx takes every turn) scans every chain and ended region on a receipt (RM-15 overlap, hand-over horizon, join lookup), in `place` / `place_untimed` / `first_free`, on untimed dispatch moves (`move_untimed`, `move_head`) and elsewhere. Packed untimed placement is quadratic (269 ms at 20 000 chains); RM-41's default bound allows about 10^6 bookings. CPU only. **No observable change is allowed** (every answer, every refusal, the ledger, `full_view()`): the oracle is B0 (`staging/old.rs` = the record as landed, `staging/shadow.rs` exact, `tests/record_differential.rs`; B0's facts: no two chains, nor a chain and an ended region, ever share a start on today's record; arrival order is visible only through the structure).

## Read first
- The record and its callers: `staging.rs` (`Record`, `Chain`, `Ended`, `Span`, `Piece`, every method), `crates/ezsdr-radio/src/segment.rs` (`may_be_handed`, close fronts), callers in `crates/ezsdr-mock-radio/src/lib.rs`, `crates/ezsdr-radio-uhd/src/provider/{control,tx,core}.rs`, `replay/tx.rs`. RM-14/15/16/40/41 in `design/07-radio-model.md`.
- Design 56 (`plan/phase8/56-halt-ends-chains.md`) §7: the three options carried from #147's step 0 and workloads W1–W8; the reviews that shaped them: `~/.cache/ezsdr-fixes/2026-12-12-d147/{fable,astra,neon}-design-review.md` (the parts on B1/B2).
- The failed treap attempt (`git show work/i146`, report and reviews in `~/.cache/ezsdr-fixes/2026-12-12-i146/`: `report.md`, `astra-code-review.md`, `neon-code-review.md`): three behaviour differences on the pre-A record, and packed placement still linear per call / quadratic over a horizon search (Astra M4).
- B0's reports: `report-b0.md`, `report-b0-fix.md` in this directory.

## What the draft must give (workflow-ops §3 step 0, item 1)
1. **A measured workload first:** which operations are hot for which realistic Run shapes (a Reactor dispatching untimed bursts; long repeat chains with switches; many timed bursts booked ahead; Stops), and the target per call. State what is measured (a release-build probe you specify for the implementer; you do not run it) vs INFERRED.
2. **≥ 2 alternatives** with rejection reasons — at least: (a) B1/B2 with overlap-aware runs; (b) one augmented interval structure over chains + ended regions (+ the Stop region); (c) accept O(k) in a named case and record it (Fable); and any simpler option you find (e.g. a `BTreeMap` by start plus a bounded neighbourhood argument, now that starts are unique). For each: the invariant it relies on, which calls become logarithmic or amortised, which stay linear and why that is acceptable or not, its size, and what it makes impossible later.
3. **Deciding principles** and a **recommendation**: the smallest structure that removes the quadratic cases of the workload; leave the rest linear and say so. Pre-release: long-term benefit over compatibility, but no observable change here.
4. **Checks against promises:** RM-15/16/40/41, EA-16 (no refusal added or changed), KL entries (does any Ceiling change? `KNOWN_LIMITATIONS.md`), and the Providers' locks (UHD: what runs under the streams lock).
5. **Test approach:** B0's oracle as the judge; the scaling check as a visited-node counter, never wall time; which B0 coverage counters must stay > 0; the treap's three counterexamples and Astra M4's packed-placement sequences.
6. **UX 3-question check:** not applicable unless an error text or user API changes (say so in one line).
7. **Owner questions:** only what is user-visible or a Ceiling; expected none. Everything else is the orchestrator's.

Tag every claim VERIFIED (read at path:line on this tree) or INFERRED. Compact: aim at ≤ 25 KB. Final reply: the recommendation in five lines, the owner questions (if any), and the path.

---

# #146 (= #147 step B) sub-step B0 — the oracle for the indexed record (brief, orchestrator, 2026-12-13)

Lane 1 (AGENTS §9 *Parallel lanes*, owner 2026-12-13). Tree: `~/local_work/Ez-SDRv4`, branch `work/i146b` (from `main` 25ddf8f4). Lane 2 works in `~/local_work/Ez-SDRv4-i149`: never touch it. Records go in `~/.cache/ezsdr-fixes/2026-12-13-i146/`. Issue: `gh issue view 146`. Background: `plan/phase8/reviews/i147-dispositions.md` (item 7, "Shadow and differential"), design `plan/phase8/56-halt-ends-chains.md`, and the failed treap attempt's reviews `~/.cache/ezsdr-fixes/2026-12-12-i146/astra-code-review.md` and `neon-code-review.md` (read them: their counterexamples are your first test cases).

**This sub-step changes no production behaviour.** It builds the oracle step B will be judged by, before B's design (step 0). B will make `Record` (`crates/ezsdr-radio/src/staging.rs`) indexed, with **no observable change at all**. So the oracle is today's record, compared exactly — no "#147 class" exception.

## Decision (orchestrator, replaces the plan of i147-dispositions item 7)
Item 7 planned to reuse the pre-#147 record (`staging/old.rs`, `main` 81505773) with a strengthened classifier. That is the wrong reference for B: B must equal the record *as landed* (#147 A, `main` 25ddf8f4), and against that reference no difference is allowed, so the classifier goes away instead of being strengthened.

## What to do
1. **Reference.** Replace the content of `staging/old.rs` with a copy of today's `Record` (staging.rs as of 25ddf8f4: `Record`, its impl, and the private types and helpers it uses that B might change — `Chain`, `Ended`, `Span`, `Piece`, `Halted`, `Switch` and their impls; reuse from `super` what B will not touch: public enums such as `Overlap`, `Carried`, `SwitchOutcome`, `Settled`, `Receipt`, `Until`, `Refusal`, and the `segment` helpers). Keep feature names `old-record` / `shadow` (gate/docs reference them). Doc comment: what it is a copy of (commit), why (B's oracle), removed when B lands.
2. **A structural view.** Add a test-only `view()` (feature `old-record`) on both records returning chains **in arrival order** (start, front, end, joined, join, repeat-ness), ended regions in order, the Stop region, the pending/early switch, `settled` in order, the ledger pieces and total. The treap failed by losing arrival order (Astra M2, M3); the view is how the oracle sees it. B will have to produce the same view from its index.
3. **Shadow: exact.** `staging/shadow.rs` compares every return value and, after each mutating call, the view plus today's probe set. Remove the #147 classifier (`live`, `under_halt`, `raise`/`switch_under_halt` stopping); any difference panics with the call and both views. Keep `EZSDR_SHADOW_LOG` counting only the grammar events that are still informative (`halt_t_decreases`, `halt_bound_decreases`, `abandon_below_stop`, `structure_on_ended`) — they tell B which sequences Providers really drive.
4. **Differential (`crates/ezsdr-radio/tests/ended_differential.rs`, rename to `record_differential.rs` and update every reference: grep the repo, including `plan/` and `mutations.json`).** Compare via `Shadow` (exact). Widen the generator from #147's grammar to **every call sequence today's record accepts without panicking or tripping a `debug_assert`** (find the preconditions by reading the record; where a precondition is a Provider obligation, generate inside it and say so in the header). It must reach, and count in `Coverage` (assert each count > 0, with a margin, over the seeds):
   - halts whose `t` or bound decrease; two and three successive halts;
   - successive switches (a switch on the repeat a previous switch installed), the abandon of a switch's successor, `move_switch` / `cancel_switch` / `settle_unresolved` with a halt between `issued` and `carried`, `lose`;
   - `take_settled` compared in order (today's test discards it);
   - shared starts (two chains with one start in different arrival orders), `drop_piece` / `end_finite` / `move_start` on a shared start;
   - `book` with generated bookings, so RM-41's value rule is compared (not vacuous);
   - **large records**: some seeds build 2 000+ chains (packed front to front, and sparse), then run the same operation mix, including placement from the front of the run (`place_untimed` from before the first chain), an expired-prefix horizon (`join_by` that has expired for the first half of the chains), and repeated untimed moves.
   Keep it deterministic (seeded LCG, no wall clock) and under ~60 s in a debug build; say the runtime.
5. **Named regressions.** Astra's three treap counterexamples (hidden join behind a surviving piece; arrival order at restoration/promotion; `end_finite` by start vs arrival) and Astra M4's packed-placement sequences as named `#[test]`s through `Shadow`, each asserting today's concrete answers (from Astra's text: e.g. `first_free(250, …)` 250, `first_free(160, …)` 160, `continuation_open(150, …)` false). They pass today; they pin what B must keep.
6. **Reach check (you report, the orchestrator decides).** In your report list, for every mutation row whose anchor is in `staging.rs`'s `Record` code (ids `I147-*`, `C2-*`, `N47S5-*`, `N99-*`, `N55*`, others — grep `mutations.json` for `crates/ezsdr-radio/src/staging.rs`), whether the differential would see it: you cannot run mutants (see rules), so instead state for each row the generator path that exercises the mutated line, or "not reached". The orchestrator then runs those rows with the differential as the only test (`remote_mutate.py`) and sends you the survivors.

## Not in this sub-step
No index, no change to `Record`'s behaviour or its production code beyond the test-only `view()`. No new mutation rows (the oracle is test code). No `design/` change.

## Before reporting
`cargo fmt --all`; through `~/.cache/ezsdr-fixes/tools/simq --host sim02 python3 plan/maintenance/tools/remote/rdev.py --host sim02 -- <cmd>` from the tree, foreground: `cargo test -p ezsdr-radio --features old-record`, `cargo clippy -p ezsdr-radio --features shadow --all-targets -- -D warnings`, and the shadow run `cargo test -p ezsdr-mock-radio -p ezsdr-radio-uhd -p ezsdr-acceptance --features ezsdr-radio/shadow --no-fail-fast` (about 20 min; with `EZSDR_SHADOW_LOG` set, report the counts). Then `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 25ddf8f4` at 0. Write `report-b0.md` in the record directory: what changed, coverage counts, runtime, the reach table, anything in today's record that looked wrong (report it, do not fix it).

## Rules (AGENTS.md — read it)
Mutation only through `remote_mutate.py`, which the orchestrator runs; never `mutate.py` locally, never a mutant in a tree. Builds/tests only through `rdev.py` (sim02; the other lane uses sim03). Kill by PID only. Test temp files on /tmp. Build output outside the tree. Do not commit, do not touch `~/local_work/Ez-SDRv4-i149`. Do not delete a test without saying why in the report. Foreground waits only. Final reply: a short summary and the report's path.
