# S1b Second Code-Review Fix Re-check (plan 36)

Model: Gemini Neon (high effort) — read-only review of `review/cr-fix2.diff` against `recheck-cr-opus.md`, `recheck-cr-neon.md`, and `dispositions.md`.

## Checks

1. **Grid arithmetic & bounds (`crates/ezsdr-sim/src/channel.rs:435-524`):** Exact. `point_at_or_before` reduces `x` and `origin`, forms `diff / lcm`, and cross-reduces `(a, c)`, `(a, d)`, `(b, c)` (with `(b, d)` coprime by `Rational`); `arrival_instant` reduces `origin`, cancels `gcd(|m|, period.den())` and `gcd(origin.den, period_den)`, checks every op, and reduces the output. All three `None` paths in `field` (`checked_minus_ticks`, `point_at_or_before`, `arrival_instant`) hit `debug_assert!(false, "CH-4: …")` then `continue`; no new refusal and no silent drop inside CH-8's bounds. Under CH-8 (`origin.den = 1`, `|origin|, |a| ≤ 2^63`, `den ≤ 2^30`, `0 ≤ D_p < 2^63`), `|a·b|` peaks at `3·2^123 < 2^125` (fits `i128` with 2+ bits to spare; `< 2^124` holds on MockRadio and when `|x − origin| ≤ 2^64`) and every `arrival_instant` intermediate/final numerator stays `< 2^95 < 2^96` even at `period.num() = u64::MAX` (VERIFIED). MockRadio meets CH-8: whole-tick origins from `timeline::lattice` (`mock-radio/src/lib.rs:3431`, `channel.rs:252`), `of_sample` receive instants (`lib.rs:987`), and period denominators `≤ 10^9 < 2^30` (`ideal` `1..=10^9`, `x3xx` `2·10^8`, `lib.rs:2206-2215`), giving `|a·b| < 2^123`.
2. **`design/11-simulation-channel.md` (CH-4, CH-8):** Matches the code and fixes the missing comma in CH-4's test list. Requiring whole-tick `origin` in CH-8's producer obligation is the right call (a `2^30` rational origin would allow `lcm = 2^60` and `a·b ≈ 2^154`) while explicitly permitting rational origins that fit `i128`. Three small bound-prose tightenings in Minor 2.
3. **New tests & mutation rows (`sim_channel.rs`, `mutations.json`):** Verified exact arithmetic and single-match anchors across all lists.
   - `ch_04_l` Case 2 (`x = (2^100+1)/2^63`, `period = (2^63+1)/2^63`): `gcd(a, d) = 1`, so skipping `gcd(b, c)` gives `a·b = 2^163 + 2^63` (164 bits, overflow) while reduced `a·b` is 101 bits, `m = 137_438_953_471`, `1000·t_num` is 110 bits, `ψ ≈ 0.9535` — kills `S1B-34`.
   - `ch_04_l` Case 3 (`origin = 1/2^50`, `s = 3^40`, `k = s+2`, `b = 2^40+15`, `period = (b−1)/b`): `m = 1`, `arrival` is 91 bits; skipping `gcd(a, c)` leaves `gcd(a, d) = 2` and `a·b ≈ 2^152.4` (153 bits, overflow) vs 104 bits reduced — kills `S1B-43` and checks 3× unreduced `at`.
   - `ch_04_o` (`"CH-4: the point"`) and `ch_04_p` (`"CH-4: "`) are `#[cfg(debug_assertions)] #[should_panic]`, match the messages, and kill `S1B-40` and `S1B-44`.
   - `ch_04_n` `|f| < 2^52` cases (`±1e9`, `0.0`) use `f as i128 % r` (independent of bit-unpacking) and kill `S1B-42` (`Δψ ≈ 0.0065`).
   - Re-anchored `S1B-6`, `S1B-15`, `M10` (and `S1B-11/12/30/32`, `M09`) match once and preserve their semantics.
4. **Regressions & bit-identity:** No regressions in `KL-17`/`KL-62`, `mr_32_a_loopback`, `complex_gain`, or `cfo_estimate.py`/README. `R ≤ 2^53` keeps the exact `(x % root_hz as f64) as i128` path; Runs without shifts stay bit-identical (`x3xx` has `den = 1`; `ideal` `rem/den` with integers `≤ 10^9 < 2^53` is IEEE-754 invariant under reduction).

## Findings

### Blocking / Major
None.

### Minor
1. **`checked_minus_ticks` does not reduce `at` before multiplying** — `crates/ezsdr-sim/src/channel.rs:494-496`
   - An unreduced `RootInstant` valid under CH-3 (e.g., `2^100 / 2^100` = tick 1) with `delay > 0` overflows `i128::from(ticks) * at.den` even though `reduced(at)` is `1/1`. Unreachable from MockRadio (`of_sample` keeps `at.den ≤ 10^9`).
   - **Fix:** Add `let at = reduced(at);` as the first line of `checked_minus_ticks`.
2. **Three bound-prose tightenings in CH-8's producer obligation** — `design/11-simulation-channel.md:87`
   - (a) With `|a|, |origin| ≤ 2^63` and `0 ≤ D_p < 2^63` (CH-6), `|a − D_p − origin|` can reach `3·2^63`, so `|a·b|` peaks at `3·2^123 < 2^125` (fits `i128`, but slightly above `2^124`); (b) the `≤ 2^30` denominator bound names `rx_grid.period` rather than explicitly bounding the `field` instant `a`'s reduced denominator; (c) "periods have terms at most 10^9" holds for both terms on `SimEngine`'s 1 GHz root, while on a non-default TM-3 root (`R ≤ 2^31`) only the *denominator* is always `≤ 10^9` (numerator up to `2^31`).
   - **Fix:** Change `2^124` to `2^125`, include `a`'s reduced denominator in the `≤ 2^30` bound, and write "its periods have denominators at most 10^9 (both terms at most 10^9 at `SimEngine`'s 1 GHz root; TM-3 caps every term at 2^31)".

Skipped: read-only review — no builds, test runs, or `remote_mutate.py` executed (arithmetic and mutation anchors checked directly via Python). Remaining risk: confirm `S1B-34`/`40`/`42`/`43`/`44` and `gate.py --mutation all` in the gate run, and replace KL-28's `<landing date>` placeholder at landing.

**PASS with minors**
