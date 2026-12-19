# S1a second fix re-check (Opus)

Model: Claude Opus 5.5 (claude-opus-5-5). This was a read-only review. I built nothing and ran no tests. `mut-cr2.log` was still running, so I judged by reading. A small Python check confirmed that every row anchor in the three touched files matches exactly once, and that no row broke compared with 4d32ecd4.
L = `crates/ezsdr-mock-radio/src/lib.rs`, R = `crates/ezsdr-sim/src/radios.rs`, S = `crates/ezsdr-radio/src/staging.rs`.

## (1) Lookup edges: correct
- `bracket` (R:621-630). Below the axis it gives (0,0), above it (last,last). An exact value or a one-value axis gives `partition_point` with `upper == lower`. Inside the axis, `1 <= upper <= last`.
- -0.0: `key()` maps the axes to +0.0 (R:558, 575). The query -0.0 is then neither below the axis nor above it, and `==` finds Exact.
- Subnormal: two distinct floats never subtract to 0 (gradual underflow), so `interpolation_t` cannot divide by zero.
- Overflow: only one side can overflow. `x - lo` overflows only for `x > 0` large, and `hi - x` only for `x < 0` large. `interpolation_t` (R:653-656) halves both sides when the span overflows, so t stays in [0,1].
- nearest: the new test (sim_radios, `ch_13_nearest_compares_both_sides…`) gives the right answer. The old per-side `span` fails it, at 1.0 vs 2.0.

## (2) Panics held by stop: correct for the asked paths
- Both catch sites re-raise at once when the latch is clear (L:1809, L:3535).
- The held panic is raised before the `rx_finish` Err returns (L:1825), before the MR-25 schedule Err returns (L:1842), at the end of `stop_at` (L:1847), and before `stopped` comes back in `Provider::stop` (L:3558). The `?`s that come before the catch cannot hold a panic.
- When `advance` panics, the code yields `Ok(false)`, so `other?` cannot drop it.
- The `device_lost_reported` early return (L:3549) cannot happen while a panic is held. A loss returns before any stage runs, and a panic stops the loss from being applied.
- State: the stream that panicked has taken its `begin` and published nothing. `rx_finish` cuts it at `now`, which b5b-p3/p6 `ended_at` pin, and `cleanup` resets the latch.

## (3) `unreachable!` at L:2651: keep it, and drop S1A-37
- The preview (L:2604) and `receive_switch` (S:1420) call the same `switch_boundary(target, switch_bound)` on the same `playing`. Between the two calls, `apply_tx_stages` touches only the samples and the latch, never the book.
- `record.switch`'s own `TimeOverflow` (S:1998) cannot be reached, because `repeat_boundary` filters `< i64::MAX` (S:2464).
- The house already writes `unreachable!` this way (L:1149, L:2420). The Kernel turns a step panic into a failed Run (KC-30), not a crash.
- A refusal arm would be dead, untested code. It would also hide a divergence after the stages had already run.
- N95-13 (`= false`) and S1A-37 (`{}`) are the same mutant: `boundary_overflows` starts false and only this line sets it. Both are killed only by the `unreachable!` panic further on (traced through mr_16 at `i64::MAX`, with the start fitting and no sync), not by their tests' own asserts. Keep N95-13, the older id, and delete S1A-37. This is a row change only.

## (4) Mutation rows: all meaningful and all killed (by reading)
- **S1A-39:** an upper-outside query now gives index 0. `ch_13_nearest_outside` at 10 dB then gets 0.0 where it expects -20.0.
- **S1A-44:** with the line dropped, the orderly-tail panic (b5b-p3, Stop at 3 ms) comes back as `Ok`, and `is_err` fails.
- **S1A-38:** with the line dropped, the due-work panic (b5b-p6, Stop at 4 ms) comes back as `Ok`, and `is_err` fails.
- **S1A-6:** the new name matches the mutant.
- **N95-13:** killed, as traced in (3).

## Findings
No Blocking and no Major findings.

**Minor m1 (production simplification, not a defect).** The halving branch in `nearest_index` (R:640-643) is dead. When one side overflows, that side really is the farther one: it is over MAX, and the other side is under `hi <= MAX`. So `inf` against a finite distance already picks the right neighbour. The bug was only the old per-side halving. A mutant of this branch would be equivalent, so it gets no row.
- Fix: delete R:640-643 and keep the plain `(x - values[lower], values[upper] - x)`.
- Correct the new test's comment: it was a halved distance against an unhalved one, not an infinite one against a finite one.

**Minor m2 (production, narrow).** The guard `!self.user_code_failed` reads the latch after the call, not whether this call set it.
- Problem 1: on a Stop after a step that already failed (latch already set), a panic in the Mock's own code in `advance` (L:3533) is held. The Stop then runs on over that partial state, and the panic is raised only at the end. It is delayed, not lost.
- Problem 2: the RX latch window (L:988-1013) also covers Mock code: `root_rate.expect`, `checked_div` and `radios::lookup`'s finite assert.
- Fix: `let before = self.user_code_failed;` before each catch, and re-raise at once when `before || !self.user_code_failed`. Optionally, narrow the RX window to the `begin`/`process` calls.

**Minor m3 (row).** S1A-37 duplicates N95-13. Delete it, as in (3).

Not checked: compilation, whether the R4 floors hold on the 60 fixed seeds, and the result of `mut-cr2.log`.

PASS with minors.
