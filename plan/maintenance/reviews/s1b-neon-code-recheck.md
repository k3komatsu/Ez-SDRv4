# S1b Code-Review Fix Re-check (plan 36)

Model: Gemini Neon (high effort) — read-only review of `review/cr-fix.diff` against `cr-astra.md`, `cr-neon.md`, `dispositions.md`.

## Summary of checks

1. **Major 1 (rational grids & unrepresentable-grid choice):** **Not clean** — `point_at_or_before` misses `gcd(a, c)` and input reduction, `at.minus_ticks(delay)` is unchecked, and silent skipping violates `mech:failure-collapsed-into-value` (Majors 1–2). Real MockRadio Runs cannot overflow: `TxGrid.origin.den = 1`, `period` terms are ≤ 10^9 on `SimEngine` (`x3xx`: `den = 1`; `ideal`: integer rates `1..=10^9`) and ≤ 2^31 under TM-3 (`RATIO_TERM_CAP`), and when `TxShared::radiated` returns `Some`, `0 ≤ x − origin < 2^63` (`stamp ≤ now ≤ i64::MAX`, `j ≥ 0`), so worst-case `|a·b| < 2^63·10^18 < 2^123` (`< 2^125` at TM-3 max) < `i128::MAX = 2^127 − 1`, and `arrival_instant` < `3·2^94 < 2^96` (VERIFIED).
2. **Major 2 (`integer_hz_mod`):** **Correct** for all finite integer `x` and `1 ≤ R ≤ u64::MAX` (`mul_mod` fits `u128`), bit-identical for `R ≤ 2^53`; `f64_mod` is algorithmically independent for `shift ≥ 0`, but `shift < 0` is untested and shares bit-unpacking (Minor 1).
3. **Major 3 (`cfo_estimate.py` & `README.md`):** **Clean** — both now make only true claims (Session-accepted `effective` frequencies, not device read-back; X310 unmeasured).
4. **Minors, mutations & bit-identity:** KL-62 (`2^-12 Hz` exact at `1.1 THz > 2^40`), KL-17 (shared-rate condition), `complex_gain` (bit-identical), `ch_04_m` (independent points `47/3`, `469/30 → 73/6`, `471/30`), `mr_32_a_loopback` (still kills M50 via `arm` grid), re-anchored rows (`S1B-6/11/12/15/30/32`, `M09`), and `S1B-35..41` are sound; Runs without shifts stay bit-identical. **`S1B-34` survives `ch_04_l`** (Major 3). KL-28 `<landing date>` remains pending landing per dispositions.

## Findings

### Major

1. **Missing `gcd(a, c)` / input reduction and unchecked `minus_ticks` drop or wrap representable grids** — `crates/ezsdr-sim/src/channel.rs:438,479-500`, `design/11-simulation-channel.md:72`
   - **VERIFIED:** `point_at_or_before` neither reduces unreduced `RootInstant` inputs (CH-3) nor reduces `a / c = diff / lcm` before multiplying. With reduced inputs `x = (2^64+1)/2^64`, `origin = 1/2^64`, `period = (2^63+1)/(2^63+3)`, `x − origin = 1` (`m = 1`), yet `a = 2^64, b = 2^63+3, c = 2^64, d = 2^63+1` have `gcd(a,d)=gcd(b,c)=1` so `a.checked_mul(b)` overflows `i128` and silently drops the path, contradicting CH-4. `at.minus_ticks(delay)` (`channel.rs:438,161`) is unchecked and panics/wraps for large `at.den` with `delay > 0` (`ch_04_l` passed `delay_ns = 0`). `arrival_instant` also leaves `origin` and its result unreduced despite its doc comment.
   - **Fix:** Add `reduce_instant(t)` (`g = gcd(t.num.unsigned_abs(), t.den as u128) as i128`), reduce `x`, `origin`, and `(a, c)` in `point_at_or_before`, reduce `origin` (and output) in `arrival_instant`, and add/use checked `minus_ticks` in `field`.

2. **Silent path skipping on `i128` overflow is `mech:failure-collapsed-into-value`** — `crates/ezsdr-sim/src/channel.rs:444-446`, `design/11-simulation-channel.md:72`
   - Although MockRadio cannot trigger it (§59 unaffected today), turning an overflow of a radiating, in-band path into `(0.0, 0.0)` hides failures as ordinary silence (and would make a future rational-origin interferer vanish, looser than hardware). Refusal at `join` is impossible because `TxGrid` exists only from `arm` (CH-8) and `at` is per-sample.
   - **Fix:** Match CH-12 directly above (`channel.rs:420-425`): state in CH-4 that grids whose reduced `m` or `t_n` overflow `i128` are a contract violation (every TM-3/MockRadio grid fits), emit `debug_assert!(false, "CH-4: ...")` on `None` from `checked_minus_ticks` / `point_at_or_before` / `arrival_instant`, keep `continue` only as the non-wrapping release fallback, and test it with `#[cfg(debug_assertions)] #[should_panic(expected = "CH-4")]` (updating `S1B-40` accordingly).

3. **`S1B-34` survives `ch_04_l`** — `plan/maintenance/tools/mutations.json:58055-58063`, `crates/ezsdr-sim/tests/sim_channel.rs:1018-1035`
   - **VERIFIED:** In `ch_04_l`, line 480 already cancels `gcd(2^33, 2^33)`, leaving `a = 2^63, b = 2^32, c = 2^33, d = 2^32 + 1`. With `S1B-34` (`let g = 1;`), `a·b = 2^95` and `c·d ≈ 2^65` still fit `i128` and yield the exact same `m`; the `huge` case overflows earlier at line 482.
   - **Fix:** Add a `ch_04_l` case that overflows unless `gcd(b, c)` runs (e.g. `origin = 0/1`, `x = (2^100 − 1)/2^32`, `period = (2^32 + 1)/2^32`, where unreduced `a·b ≈ 2^132`) plus the `gcd(a, c)` counterexample from Major 1, and verify with `remote_mutate.py`.

### Minor

1. **`integer_hz_mod` `shift < 0` branch untested and shares unpacking with `f64_mod`** — `crates/ezsdr-sim/src/channel.rs:534-535`, `crates/ezsdr-sim/tests/sim_channel.rs:1051-1075`
   - All six `ch_04_n` inputs have `|f| ≥ 2^53` (`shift ≥ 1`), leaving line 535 unexecuted/unmutated; `f64_mod` duplicates the same bit-unpacking.
   - **Fix:** Add `|f| < 2^52` cases (e.g. `±1.0e9`, `0.0` at `R = (1<<53)+1`) checked against `f as i128` directly, and add a mutation row for line 535.

2. **Missing comma in CH-4 test list** — `design/11-simulation-channel.md:74`
   - **Fix:** Insert `,` between `` `ch_04_j_the_field_against_the_reference` `` and `` `ch_04_k_extreme_frequencies_stay_exact_and_finite` ``.

---
Skipped: read-only review — no builds, test runs, or `remote_mutate.py` executed (all arithmetic counterexamples verified by hand). Remaining risk: `S1B-34` will survive the mutation gate unless `ch_04_l` is strengthened, and KL-28's `<landing date>` placeholder must still be filled at landing.

**FAIL**
