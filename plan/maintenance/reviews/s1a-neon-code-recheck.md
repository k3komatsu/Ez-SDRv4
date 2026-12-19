# S1a Second Fix Re-Check (Neon)

Model: Gemini Neon (High). Read-only inspection of `/tmp/s1a-cr2-neon` (`4d32ecd4` + fixes), `review/cr-fix.diff`, `review/cr-fix2-only.diff`, and round-1 re-checks.

## Checks

1. **`nearest`/`bracket`/`interpolation_t` (`crates/ezsdr-sim/src/radios.rs:621-658`):** Correct on every edge. `bracket` clamps out-of-range to `(0,0)`/`(last,last)`, handles single-valued axes and `-0.0` (keys normalized via `x + 0.0`; `partition_point` + `==` matches `0.0 == -0.0`), and returns `Interpolated` only when `values[lower] < x < values[upper]`. `nearest_index` halves both sides whenever either difference overflows (when one overflows, both operands have exponent `>= 970`, so halving is exact and cannot overflow or underflow), resolving ties to `lower`. `interpolation_t` avoids subnormal halving when `x1 - x0` is finite and scales both numerator and denominator when `x1 - x0` overflows.
2. **`stop` `catch_unwind` & held panics (`crates/ezsdr-mock-radio/src/lib.rs:1795-1848,3523-3560`):** When entered with latch unset, both `stop` and `stop_at` hold only stage panics (latch set) and immediately re-raise the Mock's own. `stop_at` calls `raise_held(panicked)` before returning on `rx_finish` or `time.schedule` errors; `stop` binds `stopped = self.stop_at(...)` and re-raises `panicked` before inspecting `stopped`. State is consistent before resume: `rx.domain` is ended by `rx_finish`, `rx.begin` is unused once latched, no lock is held across stages, and `stop_at` completes `stop_tx`, `rx_finish`, and `medium.release(Floor::Never)`. One edge remains when `stop` is entered with latch *already* set (Minor 1).
3. **`unreachable!` in switch path & `N95-13`/`S1A-37` (`lib.rs:2601-2654`, `mutations.json:17189-17198,57249-57258`):** `switch_boundary` and `receive_switch` (`crates/ezsdr-radio/src/staging.rs:1410-1429`) take identical inputs with `tx[k].book` untouched between them, so `unreachable!` cannot fire today, **but** it turns any future drift into a release panic (unlike `debug_assert_eq!` at `lib.rs:2646`). **Recommend:** keep a harmless refusal arm (`debug_assert!(false, ...); Some(overflow.into())`) without a mutation row, and **keep `S1A-37` alone (drop `N95-13`)**: both apply the same semantic no-op to `boundary_overflows` at `lib.rs:2606`, `S1A-37` guards the preview's actual purpose (refusing before TX stages), and `N95-13`'s name is stale (it would also survive under a plain `Some(overflow.into())` without `debug_assert!`).
4. **Mutation rows (by reading):**
   - `S1A-39` (`radios.rs:627`): unique anchor; upper-outside returns `lower=0`, so `ch_13_nearest_outside` gets `0.0` instead of `-20.0` — killed.
   - `S1A-44` (`lib.rs:1846-1847`): unique anchor; swallows orderly-tail panic in `stop_at` — killed by `b5b-p3` in `s1a_b5b_a_panic`.
   - `S1A-38` (`lib.rs:3556-3559`): unique anchor; swallows due-work panic in `stop` — killed by `b5b-p6` in `s1a_b5b_a_panic`.
   - `S1A-6` (`radios.rs:566`): unique anchor; name now accurate; `ch_13_reader_refuses`'s non-rectangular case `(0,0),(10,0),(0,10)` fails as duplicate instead of non-rectangular — killed.
   - `N95-13` (`lib.rs:2606`): unique anchor; killed on the current tree only via `unreachable!` panic in `mr_16_a_switch_whose_boundary_...` (redundant with `S1A-37`, Minor 2).
5. **Regressions:** None in production code. `KL-20`, `apply_tx_stages`'s `debug_assert!`, and R4 floors are clean (minor note on R4 `early` below).

## Findings

- **Blocking / Major:** None (production: none; test/row/text: none).
- **Minor 1 (production — `crates/ezsdr-mock-radio/src/lib.rs:3531-3539`):** If `self.user_code_failed` is *already* `true` on entry to `Provider::stop` (the standard post-stage-failure path), `advance(now)` runs non-stage work (TX emission, `rx_settle`, `release_and_retire`) inside `catch_unwind` while `!self.user_code_failed` is `false`, so a Mock-internal panic there is held across `stop_at` instead of re-raising at once. **Fix:** skip `catch_unwind` when `self.user_code_failed` is already `true` (no stage can run once latched), or capture `let was_failed = self.user_code_failed;` and guard `Err(payload) if was_failed || !self.user_code_failed => std::panic::resume_unwind(payload)`.
- **Minor 2 (production + row — `crates/ezsdr-mock-radio/src/lib.rs:2651`, `plan/maintenance/tools/mutations.json:17189-17198`):** Replace `unreachable!(...)` with `{ debug_assert!(false, "a boundary that overflows is refused by the preview"); Some(overflow.into()) }` and drop duplicate/stale row `N95-13` (keeping `S1A-37`).
- **Minor 3 (test — `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:1642`):** R4's `early` counts `at < 10_000_000` (first step), whereas block 0 ends at 2 ms (`2_000_000`). **Fix:** optionally tighten `early` to `< 2_000_000` if specifically pinning pre-first-block faults.

Skipped: read-only review (no build, tests, `rules.py`, or `remote_mutate.py` run); risk is unverified runtime execution or anchor uniqueness outside inspected files.

PASS with minors
