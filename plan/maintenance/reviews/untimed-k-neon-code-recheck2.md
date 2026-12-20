# Fix re-check 2: step K (plan 37) text fixes

Model: Gemini Neon (high effort). Read-only (no repo edits, builds, or tests).

## Checks
1. **Stale wording gone & matches TM-13d (`d` = distance on the clock):** VERIFIED. `crates/ezsdr-kernel/src/time/domain.rs:143`, `schemas/sample_clock_record.v1.json:29`, `schemas/manifest.v1.json:447`, `schemas/server/reply_frame.v1.json:447`, `design/01-time-model.md:89`, and `plan/maintenance/37-untimed-devices.md:220` now use `` `d`, the distance on the clock from [the start's/that] sample ``; repo-wide grep found zero remaining `"root time since ..."` occurrences.
2. **Three schemas diff:** VERIFIED against committed K1+K2 (`HEAD`) and prior `cr-fix.diff` (where `schemas/` was untouched): `review/cr-fix2.diff` changes only the single `drift_uncertainty_ppb.description` line in `schemas/manifest.v1.json:447`, `schemas/sample_clock_record.v1.json:29`, and `schemas/server/reply_frame.v1.json:447`, matching `domain.rs:143` byte-for-byte; all three parse as valid JSON with no structural or version changes. (Direct `origin/main` diff could not run because `/tmp/k-crfix2-neon` has no `.git` dir; K1 itself added `ClockEstimate` on top of `origin/main`.)
3. **Growth + total bound consistency:** VERIFIED for normative and landing text. `design/01-time-model.md:174` (TM-13d, 1,253 chars) and `plan/maintenance/37-untimed-devices.md:224` (K-4) are byte-for-byte identical and state the bound as growth (`⌈d·ppb/10^9⌉`) with total bound `uncertainty_ticks + ⌈d·ppb/10^9⌉` when both fields exist; `plan/maintenance/37-untimed-devices.md:249` (§7.2) matches both and keeps `52 631 579 ppb` for 5% slow.
4. **Nothing else changed:** VERIFIED. Relative to prior `cr-fix.diff` (10 files), `review/cr-fix2.diff` (13 files) adds only the doc/spec/plan text edits above and the 3 single-line schema description updates. All 42 `K1-*`/`K2-*`/`K3-*`/`PD2-10` anchors in `plan/maintenance/tools/mutations.json` still match uniquely.

## Findings
- **Minor 1 (`plan/maintenance/37-untimed-devices.md:74`):** §4.3 still states `drift_uncertainty_ppb` only as the sum `uncertainty_ticks + ⌈d·ppb/10^9⌉`, omitting the growth form for a drift-only record that `design/01-time-model.md:174`, `37:224`, and `37:249` now state. Non-normative prose only; align to §7.2 if desired.

Skipped: `git diff origin/main`, `rules.py --base`, `cargo test`, `schema_freeze`, and `remote_mutate.py` (no `.git` dir; read-only review). Risk: `schema_freeze` and `rules.py` remain for the gate run to confirm.

Blocking 0 / Major 0 / Minor 1. Model: Gemini Neon (high effort).
**PASS with minors**
