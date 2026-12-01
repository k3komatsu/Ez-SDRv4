Owner 2026-11-21 (「推奨でok」): #124 — a requested value within a relative 1e-12 of a grid point is that grid point: no coercion recorded, the Manifest's effective value is the grid point; one place (`Grid::contains` / the nearest-point rule in crates/ezsdr-radio, shared by MockRadio and the UHD Module); the accepted set does not widen. Alternative rejected: exact membership (accept records a 1-ulp coercion every Run; reject refuses).
Orchestrator: not risky (one comparison rule; no queue/deadline/identity/lifecycle/FFI/fake boundary). AGENTS §9 step 0's Fable review skipped: the owner chose between the two alternatives the issue names and the mechanism is one function; the owner may reverse. Sol reviews the code.

2026-11-21, implementer report (Sonnet): the decision's premise is refuted — a Provider-side snap with no recorded coercion is refused by the Kernel's MA-12 re-match at prepare (`prepare.rs:293`: effective ≠ the Spec's exact `Eq`, and no coercion exempts the key), verified with MockRadio Spec Runs at N=11 (`1/(11/200e6)`) under accept and reject → `Failed{Prepare}`. Making it work needs a Kernel change (carry validate's applied value, or tolerant Eq in matching) — step 0 territory. The issue's example `1/(14/200e6)` is exactly `200e6/14`; 1-ulp cases are N = 3, 6, 11, 17, 22. Brought back to the owner (AGENTS §9: a review refuting the premise of an owner decision). Tree left as is in the worktree (Provider snap + 3 tests, not landable alone).

Owner 2026-11-21 (after the refuted premise, 「はい、Fableレビューもしていいですよ」): go with a Kernel change — numeric `Eq` matching treats values within a relative 1e-12 as equal, one Kernel function used by matching and the MA-12 re-match; the Provider snap (Grid::snap) stays. Full AGENTS §9 step 0: Opus design draft, then Fable 5.2 review, then owner points, then brief.
Owner 2026-11-21 point 1 (「ok」): tolerance only where an applied value meets the request — MA-12 re-match and KC-24 step 10 (applied always replaces the value); validate's satisfies stays exact; one Kernel function also used by Grid::snap; coercible Num keys.
Owner 2026-11-21 point 2 (「ok」): Min/Max/Range bounds and Set members use the same tolerance (Provider side, RM-8).
Owner 2026-11-21 point 3 (「ok」): a runtime update's action log keeps the asked value; the applied grid value is not written (no schema field).
Owner 2026-11-21 point 4 (owner asked about relative+absolute; 「ok」): the relation is math.isclose(v, g, rel_tol=1e-12, abs_tol=1e-12) — the absolute floor fixes values near 0 (gain 0.3-0.1-0.2 → 0); RM-8 gets one sentence (13 significant digits always reach the grid value); no KNOWN_LIMITATIONS entry.

Fable 5.2 review (fable-review.md, claude-fable-5-2, ~0.17 M subagent tokens): sound with changes. Orchestrator: M1 adopted (tolerance only for coercible keys — `key_decl(..).coercible` at both Kernel sites, test + row); m1–m9 adopted (relation text/tests to isclose rel+abs, -0.0 normalised in snap, Range/continuous-grid ends snap, Kernel single judge, pick_node note for 8b, RM-8 producer obligation "one grid value per ball" + a test over every profile grid); A′ does not replace (a2) (twice the Kernel diff, a schema field; only worth it for M2 (c)). Owner pending: M2, point 4's Vocabulary obligation.
Owner 2026-11-21: M2 (b) — the RF-envelope band and gain comparisons use the Kernel relation at the Validate stage only (prepare/runtime stay exact on the applied value); lands after the 11-27 placement (crates/ezsdr-radio/src/lib.rs is bench-frozen). Tolerance stays rel 1e-12 (owner asked "why so many digits": it absorbs float error, not user digits; a coarser one buys only 12-digit literals and must stay below ~8e-11 for the 1 Hz step at 6 GHz). Point 4 condition: no Vocabulary obligation sentence (owner: nobody uses such fine values); revisit at the pre-freeze rule check if a small-unit coercible key appears.

---- design brief

# Design brief (AGENTS §9 step 0): numeric equality with a relative tolerance in the Kernel (#124)

Repository `<main tree>/` (main, read-only for you). Write the draft to `~/.cache/ezsdr-fixes/2026-11-21-n124/design-draft.md`. Do not edit anything under `~/local_work/`.

## Goal and the owner's direction (decided)
An experimenter computes a rate in Python, e.g. `1/(11/200e6)`, which is 1 ulp off the X3xx grid point `200e6/11` (also N = 3, 6, 17, 22). Today: under `accept` the Run records a 1-ulp coercion; under `reject` it is refused. The owner wants such a value to *be* the grid point: no coercion recorded, the applied value is the grid point, under every policy. A Provider-only fix fails: a Provider snap (`Grid::snap` in `crates/ezsdr-radio/src/device.rs`, in the worktree `<worktree>/`, `git -C … diff`) with no recorded coercion is refused by the Kernel's MA-12 re-match at prepare (`crates/ezsdr-kernel/src/plan/prepare.rs` ~293: `satisfies(Eq, One)` exact, and no coercion exempts the key), verified with MockRadio Spec Runs. **Owner direction (2026-11-21): the Kernel treats numeric values within a relative 1e-12 as equal for `Eq` matching, in one Kernel function used by matching and the re-match; the Provider snap stays.** Do not relitigate the direction; design it well, and say plainly if you find it unsound.

## Evidence pointers
- Kernel: `crates/ezsdr-kernel/src/plan/matching.rs` (~81 `match_constraints`, `satisfies`), `plan/prepare.rs` (MA-12 re-match, SB-44/44a, the refused set), `admission.rs` (~223: runtime Actions record a coercion when applied ≠ requested), `plan/validation.rs`, the `Value`/constraint types (`spec.rs`), and every other place a numeric `Eq`, `AnyOf`, `Set`, `Min/Max/Range` is compared (search).
- Specs: design/03 (SB-6, SB-30, SB-37, SB-44, SB-44a, SB-46), design/05 (MA-12), design/06 if admission is there, design/07 RM-8 (coercion rules), the Vision §11/§52 if they state exactness. AGENTS.md §2 rule format, §3 constraints (Kernel stays small; Mock enforces the hardware envelope; old documents not silently reinterpreted), §6 (pre-release: long-term best).
- Issue: `gh issue view 124 -R k3komatsu/Ez-SDRv4` (its comments include the owner decision).

## What the draft must contain (AGENTS §9 step 0)
1. The user-facing contract: what an experimenter can and cannot do (which keys, which constraint kinds, what the Manifest shows as requested/applied/effective, coercion records, refusals under `reject`).
2. At least two alternatives with the reasons each is rejected — at least: (a) the owner's Kernel tolerance; (b) tolerance declared per capability/grid by the Provider (e.g. the device node declares a tolerance the Kernel uses); (c) carry validate's applied value through to prepare instead of tolerant equality; (d) keep exact. Say which you recommend within the owner's direction.
3. The principles that decide cases: `Eq` vs `AnyOf` vs `Set` vs `Min/Max/Range` bounds (does a `Min(v)` with an applied value 1 ulp below v pass?); integers; zero and values near zero (relative tolerance at 0); NaN/inf; non-rate keys (frequency 1e9 → ±1 mHz, gain); keys of other Modules (Sink, Executor) and Vocabulary-defined keys — is a Kernel-wide tolerance acceptable for every numeric key, or must it be scoped; determinism and content hashes (a Spec's hash, a Manifest's recorded values); where the tolerance constant lives (one place).
4. A check against existing promises: SB-6/SB-44/SB-44a/SB-46/MA-12/RM-8/EA-*, KL entries, "Mock enforces the hardware envelope" (does a tolerance widen what Mock accepts beyond the X310?), schema-first/old documents.
5. Hardware evidence (VERIFIED/INFERRED): what UHD does with a rate 1 ulp off (coerces to the master-clock divisor — check UHD 4.10 source if you can reach it, or mark INFERRED); does the device's actual rate equal `200e6/N` exactly as a double.
6. What the choice makes impossible later.
7. The concrete change list: Kernel functions, spec rules and their text, tests (failing first, both Providers, accept and reject, the boundary), mutation rows, and the size estimate.

Be adversarial and evidence-driven; cite `path:line` for every code claim; mark INFERRED what you could not verify. Concise: aim for 2–4 pages.

---- implementation brief

# #124 — numeric equality with a tolerance where an applied value meets the request (AGENTS §9 step 0 done) — Sonnet alone

Worktree `<worktree>/`, branch `work/n124` (base main `d55c5bb6`; main is now `2ffe3edb`, docs only — do not rebase, the orchestrator does). The tree already holds an earlier Provider-only attempt (`Grid::snap` in `crates/ezsdr-radio/src/device.rs`, three tests) — keep what fits the design below, change the rest. Do not commit, stash, push, reset or switch branch. Work dir `~/.cache/ezsdr-fixes/2026-11-21-n124/`. **Implementer mode: you alone, no DeepSeek or other model.**

**Read first, in this order:** `decision.md` (the owner's decisions — they bind), `design-draft.md` (Opus; the design, §2 the comparison-site table, §8 the change list), `fable-review.md` (Fable; M1, M2 and m1–m9 are all adopted as decision.md says). Where the draft and the decisions differ, the decisions win: the relation is `|v−g| ≤ max(1e-12·max(|v|,|g|), 1e-12)` (Python's `math.isclose(v, g, rel_tol=1e-12, abs_tol=1e-12)`), not relative-only.

**Risk: risky** (a Kernel contract, frozen at v4.0, and an RF-safety check). Steps: (1) write a short test plan to `test-plan.md` in the work dir first — per site of design §2 (and Fable's M1, M2, m3, m4/m8, m7 points) the test, what it asserts, the wrong change it catches — then (2) stop and report the plan only; the orchestrator has it reviewed before you write code. Do not write production code in this run.

**Bench freeze** (the paths `plan/phase8/tools/place_measurement.py` DEFINES: `crates/ezsdr-radio-uhd/tests/hardware.rs`, `tests/common/measurement.rs`, `tests/common/measurement/`, `crates/ezsdr-radio/src/lib.rs`, `crates/ezsdr-radio/src/measurement.rs`): M2 (b) needs `crates/ezsdr-radio/src/lib.rs`; plan it, it will be implemented in this branch, which lands only after the 2026-11-27 records are placed.

Report (Japanese, short): the plan's path and a summary (number of tests per site, the mutation rows planned), and any point where the design is unclear or the code contradicts it (with path:line).
