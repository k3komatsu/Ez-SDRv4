# Brief — Phase 10 stage A (wording and small cleanup)

You are the implementer for Phase 10 stage A of Ez-SDR v4. Work ONLY in the git worktree `~/local_work/Ez-SDRv4-p10` (branch `work/p10`). Never touch `~/local_work/Ez-SDRv4` (another lane works there) or any other checkout. Do not commit, push, rebase or switch branches; the orchestrator commits.

Read first, in this order: `AGENTS.md` (§2 the spec format and Vision rules, §6, §7, §9 Maintainability), `plan/phase10/00-overview.md` (the decisions), `plan/phase10/01-design.md` §3, §5.1–5.2, §7 (row A), §9 (O1–O5, O11), and `plan/phase10/reviews/fable-design.md` (Minor: TM-15; Pre-freeze must-have 6).

## Risk
Not risky (no queue, deadline, identity, lifecycle, FFI or fake/hardware boundary changes). No test plan. Self-review is waived; a Terra review follows your report.

## Scope (all of it, nothing else)
1. **P10-1 recorded.** `plan/maintenance/33-radio-generality.md` §6 decision 1 already says withdrawn (2026-12-05); check, and make handoff's §3 row "汎用性の点検の続き" say decision 1 is withdrawn (note 47 left no key to narrow) and decision 4 goes into Phase 10 stage A (done by this stage).
2. **UC-6 wording** (design 01-design §5.2 first bullet): `design/05-module-api.md` UC-6 — "a device that applies commands only on a sample grid advances it to the next sample instant" becomes "a device that applies commands only on a grid of instants advances it to the next instant of that grid, which its Provider declares". Kernel text only; no capability, no RM-21 change.
3. **MA-22 and `EdgeKind`** (O1, M6): remove `EdgeKind::{Event, Action}` (defined `crates/ezsdr-kernel/src/plan.rs`, excluded in `plan/graph.rs`; only `Stream` is ever built, `plan/islands.rs`) and the code that only exists for them; rewrite MA-22's text to what the code does (stream edges only; a resource is one node — state the Ceiling). Retarget or remove the mutation rows that named the removed code (every `mutations.json` under `plan/`; `rules.py` checks every row's anchor matches exactly once). If removing an enum variant changes a schema, regenerate it as the repo does and keep `schema_freeze` green; if it would change a schema, STOP and report instead.
4. **MA-30's Ceiling** (O2): no Action latency is added; a same-instant Action cycle ends in STEP_LIVELOCK. Replace "re-marked to the first Executor that applies Actions".
5. **MA-28, spec 05 §4 `Endpoint` note, Vision §15, §19, §32** (O3, item 4 of 01-design §3.1): one data thread steps Executors and Sinks (KC-46); Islands do not run on their own threads, affinity and rt_policy are refused in v4.0. Keep each Vision section's reasons; a normative point cites the spec (`Normative:` line). Add a row to the Vision index's revision history table.
6. **KC-2, KC-2a, MA-30 table** (O4, O5): RealtimeEmulation is not in v4.0 ("(Phase 10)" → not in v4.0); KC-2a's "before Phase 10" → "in v4.0". MA-30's table row stays as that class's contract.
7. **Budget arithmetic withdrawn** (P10-4): MA-39's admission budget / block-period arithmetic, TM-15's promise of admission arithmetic (`design/01-time-model.md` ~:185), and Vision §19's budget arithmetic. A withdrawn rule keeps a one-line stub (rule IDs never reused). Budgets stay as the run-time check of stage B (say "checked at run time on hardware (spec 14)" without inventing the event payload).
8. **spec 14's out-of-scope section**: align with the decisions (Executor applies Actions in stage C, hardware classes in stage B — write the current state, e.g. "not yet", never future plans with dates; or cite `plan/phase10/00-overview.md` only from plan files, not from design/).
9. **Carried-over "Phase 10" lines** (O11, 01-design §3.1 items 13–15): in `plan/phase2/`, `phase3/`, `phase4/`, `phase7/` overviews, spec 07's R9 and Deferred, spec 09, spec 18 — replace "Phase 10" with what is now true (link-fed TX: after the v4.0 freeze; the rest per 00-overview). Close P2-3 as obsolete in `plan/phase4/00-overview.md` (the key no longer exists, `design/07` ~:296-304).
10. **Freeze definition** (Fable must-have 6): in the freeze checklist (handoff §4, or the file it links), add the list of refusals that may lift after v4.0 without a Kernel major: `cross_process` (`crates/ezsdr-kernel/src/plan/islands.rs` ~:36), Island affinity and rt_policy, RealtimeEmulation, device-paced child Runs, MA-22's resource-level cycle node (needed for link-fed TX to the same radio). One line each.

Line numbers above are approximate (`~`); find the text, do not trust the number.

## Rules
- Spec format (AGENTS §2): specs 01–07, 09, 18 are DA-1: a rule is normative text only, ends in an indented `*Test:*` line, no rationale/history/issue numbers/dates in the body; history goes to the spec's closing `## Changes` table (one row per change). Specs 08, 10, 11, 14, 16 keep history inline, but their history markers and lines over 1 500 characters must not grow (`rules.py`). Never renumber or reuse a rule ID or a Vision `§N`.
- A rule whose `*Test:*` line names a test that no longer applies: rename/point to an existing test, never to a test that does not exist (`rules.py` checks).
- No version bumps, no `SCHEMA_CHANGELOG` entries (AGENTS §6).
- Build output never inside the tree. This PC carries no build load: run cargo through `python3 plan/maintenance/tools/remote/rdev.py -- <command>` (sim02/sim03). Never run `mutate.py`; never apply a mutant to the tree. Temp files on /tmp. `PYTHONDONTWRITEBYTECODE=1` for Python.
- Run in the foreground and wait for each command to finish.
- Do not touch `crates/ezsdr-server`, `python/`, `crates/ezsdr-radio-uhd`, `crates/ezsdr-mock-radio`, `design/vision/04`'s §23, `KNOWN_LIMITATIONS.md` (another lane changes them).
- Errors seen in earlier steps, forbidden: adding a new mechanism the brief does not ask for; deleting a reachable test without a replacement; leaving a mutation row whose anchor no longer matches; writing future plans or dates into `design/`.

## Checks before reporting
1. `cargo fmt --all` (through rdev.py is fine), then `python3 plan/maintenance/tools/remote/rdev.py -- cargo test -p ezsdr-kernel` and `-- cargo clippy -p ezsdr-kernel --all-targets -- -D warnings` (and the workspace build if the enum is used elsewhere: `-- cargo build --workspace --all-targets`).
2. `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base f2034975` → 0 problems (allow it several minutes).
3. `git status --short` lists only files in scope.

## Report (short)
Per scope item: the files and rule IDs changed, one line before → after for each normative change; removed code and mutation rows (each row id: removed or retargeted, and to what); commands run with their results; anything you could not do, and why. No diff dump.
