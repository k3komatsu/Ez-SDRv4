# #124 — test plan v2 (AGENTS §9 step 2; amended after Sol's review, `sol-plan.md`, `plan-dispositions.md`)

Names: `close(a: f64, b: f64)` = `|a−b| ≤ max(1e-12·max(|a|,|b|), 1e-12)`, the single Kernel definition (`ezsdr_kernel::spec::close`); `Scalar::cmp_applied` is `partial_cmp` with two `Num`s that are `close` `Equal`. "g" a grid value, "v" the written value; bit-exact = `to_bits`. Rate cases N = 3 and 11 (both ulp directions: `1/(N/200e6)` is above g for N=3, below for N=11); every case first asserts `v != g`. `next_up`/`next_down` = one representable step. Kernel host: `tests/spec_binding.rs`, `tests/coordinator.rs`; doubles `TestProvider` (`test.grid` coercible Num; `test.gain` non-coercible Num), new knobs only in `tests/support`.

## What v2 changes (per Sol)
- 0.1/5.1 use exact boundary tables: `(0, 1e-12)`, `(1e12, 1e12−1)` and their next representable values outside; continuous grids tested for interior (applies v itself) and endpoints (snap to end) separately.
- 2.7/4.2 isolate their guards: next_up(20) case on a `Range` fixture (narrowing passes); SB-44a has its own near-but-different payload with `effective` = preview; a 1-ulp false `requested` echo at Validate and Prepare; the Prepare malformed-coercion case has an empty preview and the bogus close coercion only in `prepare`'s report.
- Session cases assert the recorded coercion **and warning** (a Session cannot set `reject`); close-admitted / far-refused under explicit `reject` through a Spec schedule.
- New runtime RF refusal: Mock `ideal`, TX enabled, gain 3.0, envelope max 3.0, update next_up(3.0) → RM-19, zero dispatch, effective unchanged.
- Dropped: 1.3, R4 (as planned), 0.7's sweep, 4.6, the repeated Provider policy matrices, the `ideal` whole-hertz Run (the shared RM-8 table covers it). Merged: 2.8 into 2.2; 3.1/3.6/3.7 into one Session case; 7.1–7.3 into one RF table. R15 retargeted to bypass `close` at `Grid::snap`. 2.9, 3.8, 5.9 are verification (existing suite), not tests.
- Added: `Range{v,v}` both ulp directions (N=3, N=11); a `Set` with no close member; discrete spacing checked analytically against both radii; FakeDevice `apply` trace; a 1-ulp reversed-band RF case; Python asserts the Manifest's Spec keeps v.

## A. Pure rules (tables)
| # | Test | Asserts | Catches |
|---|---|---|---|
| A1 | `sb_6a_the_relation` (Kernel, one table, both argument orders) | `close(0, 1e-12)` true, `close(0, next_up(1e-12))` false; `close(1e12, 1e12−1)` true, `close(1e12, 1e12−1−next-step)` false; −2.8e-17 vs 0 true; `-0.0` vs `0.0` true; `1e-9` vs `1.0005e-9` true (documented); 18181818.181818184 vs `1/(11/200e6)` true; `g(1±1e-9)` false for g=1e9; `Scalar::cmp_applied` agrees with `close` on every row and gives `Greater/Less` outside; `Int`–`Int` exact; `Int(10^15)` vs `Num(1e15+0.25)` not Equal; `Int(3)`/`Num(3.0)` Equal; `Int(3)`/`Num(3.0000000000001)` not; `Str`/`Bool` unchanged, cross-kind `None` | constant 10× off; floor missing or read as a conjunction; relative part against one argument; `Int` arm tolerant |
| A2 | `sb_6a_is_not_equality` | `g(1+0.9e-12)`, `g(1−0.9e-12)` each Equal g, not each other; `Num(g) != Num(g+1ulp)` (`PartialEq`), their `canonical`/hash differ; the existing `sb_6_equality_is_exact_and_the_matcher_agrees` unchanged | tolerance in `PartialEq`/hash |
| A3 | `sb_6a_the_spec_hash_is_the_documents` | two Specs one ulp apart in a rate hash differently | tolerance in the hash |
| A4 | `rm_08_snap` (radio, tables) | `Values`: g(1±0.9e-12) → g exactly, outside → None, both sides of ends; `Integer`, stepped `Step` likewise (ends too); continuous `Step{0}`: in-range interior → v itself (not a grid g), end ± inside band → the end, outside → None; non-finite None; near 0: gain −2.8e-17 → `+0.0` (sign bit clear), `snap(-0.0)` sign clear | relative-only (m1); `-0.0` in `effective` (m2); continuous ends not clamped (m3); a second tolerance copy |
| A5 | `rm_08_grids_have_one_value_per_ball` (m6) | for every profile grid (`x3xx::rates`/`tx_rates` for each supported master clock, each front end's frequency/gain steps, `ideal`'s `Integer` rates): discrete spacing checked **analytically** against both radii: `Values`: min adjacent gap `> max(1e-12·max, 1e-12)` taken at each pair; `Step`: `step > 2·max(1e-12·hi, 1e-12)`; `Integer`: `1 > 2·max(1e-12·hi, 1e-12)` | a future grid with two values in one ball (adjacent-not-close alone does not prove uniqueness: 0 and 1.5e-12 both accept 0.75e-12) |
| A6 | `rm_08_coerce_selection_and_report` | via `Description::coerce` on x3xx rx/tx rates N=3 and 11, freq `0.1·3·1e9`, gain `3·0.1·10`, `ideal` rate `1e6(1+1e-13)` (and `1_000_000.5` whole-hertz refusal): applied bit-exact g, no `Coercion`; at (1+1e-9) a `Coercion{v → g}`; `Eq(Int)` on a synthetic grid with a value within band of the integer: a coercion (m8); **`Min/Max/Range/Set`** (owner point 2): `Min(1/(3/200e6))`→66.67 MS/s, `Max(1/(11/200e6))`→18.18, `Range{v,v}` both ulp directions → g, `Set([v, 20e6])` → g(v), a `Set` with no close member keeps today's first-on-grid result; bounds 1e-9 off keep today's result | record rule ≠ Kernel relation; `Range` upper exact; bounds exact; whole-hertz order |

Rows: R1 `close` relative part → exact (A1); R2 floor removed (A1,A4); R3 Int-arm tolerance (A1); R15 `Grid::snap` bypasses `close` (local band) (A4,A6); R16 `-0.0` normalisation removed (A4); R17 coercion record back to exact `!=` (A6); R18 `Set` exact (A6); R19 `Range` upper exact (A6); R20 whole-hertz before snap (A6).

## B. Kernel wiring
| # | Test | Asserts | Catches |
|---|---|---|---|
| B1 | `sb_6a_validate_matching_stays_exact` | `satisfies(Eq(g+1ulp), One/AnyOf/Range{g,g}/Set)` false; existing `sb_06_constraint_match_table` passes | tolerance in `satisfies` |
| B2 | `sb_7_a_one_ulp_eq_on_a_non_coercible_key_is_refused_at_validate` | `test.gain` `Eq(1.0+1ulp)` vs `One(1.0)`: rejected "not coercible" | scope leak |
| B3 | `ma_12_rematch_within_and_beyond` | coercible `test.grid` `Eq(g(1+0.9e-12))`, `effective` g, no coercion, `accept` and `reject` (explicit): Ok, `effective` bit-exact; `g(1+1.1e-12)`, `g(1+1e-9)`: re-match violation with `requested` the Spec's Eq; the 18→20 MS/s silent change refused | exact re-match; band widened; "on the grid" exemption |
| B4 | `ma_12_rematch_bounds_and_sets` | `Min/Max` just inside band pass, outside refused; `Range` upper end within band passes; `Set` member within band passes | `Eq` tolerant but order exact |
| B5 | `ma_12_rematch_is_exact_for_non_coercible_and_ext_keys` (M1) | `test.gain` (`Range`-declared, non-coercible) `Eq(1.0)`, lying `effective 1.0+1e-13`: refused; an `ext.` key likewise; an `Int` key and a kind change stay exact | `coercible` gate missing |
| B6 | `ma_12_narrowing_stays_exact` | Num `AnyOf[g1,g2]` declaration, `effective` next_up(g1): narrowing refuses (not the re-match); exactly g1 passes | narrowing tolerant |
| B7 | `sb_44_exact_report_comparisons` | (a) SB-44a: preview 19.5→20, reported coercion applies next_up(20), `effective` = 20 (equal to the preview): refused by SB-44a; (b) SB-44: `effective` next_up(20) on a **`Range`** fixture (narrowing passes) with preview 20: refused by the preview comparison; (c) a 1-ulp false `requested` echo in a reported coercion refused (`false_request`) at Validate and at Prepare | tolerance reaching Module-vs-Module comparisons |
| B8 | `sb_44_a_reported_coercion_that_is_no_change_is_refused` | Num key, reported `Coercion{requested v, applied g}` with `close`: Validate: `ezsdr.coercion` violation `SB-44: …`, `requested` the Spec's Eq, not in `coercions_preview`, under `accept` and `reject`; Prepare: validate returns an **empty preview** (honest), `prepare`'s report alone carries the bogus coercion: violation, no policy outcome; Runtime: at step 10 → `Rejected`, nothing dispatched; outside band (1.1e-12) accepted at all three; `Eq(Int)` answered by a `Num` is not refused | one judge missing at any of three sites; wider than the relation |
| B9 | `kc_24_a_session_update_within_the_tolerance` (one Session case) | `SetParameter(test.grid, v)` v within band: `Admitted`, empty coercions/warnings; the double receives and the registered check's `proposed` sees g bit-exact, the check's `requested` is v; `run.effective()` g bit-exact; the log entry's action keeps v | Kernel records "RS-17"; value not replaced |
| B10 | `kc_24_a_session_update_beyond_the_tolerance` | v=g(1+1e-9): one `Coercion{v→g}` and its warning (Session policy is `warn`); the non-coercible `test.gain` answered `v(1+1e-13)` likewise records a coercion + warning | band widened; `coercible` gate at step 10 |
| B11 | `kc_24_a_schedule_update_under_reject` | Spec schedule `UpdateParameter` with explicit `reject`: v within band admitted, configuration g; v=g(1+1e-9) refused `ezsdr.coercion` | tolerance missing from the schedule/policy path |
| B12 | existing `rs_17_*` (`coordinator.rs:1329,1347,1384`) incl. the kind-only test | pass (J228/J244 re-anchored) | |

Rows: R5 re-match exact order (B3); R6 re-match `coercible` gate removed (B5); R7 narrowing tolerant (B6); R8 KC-24 comparison exact (B9); R9 `*value = applied` back inside the `if` (B9); R10 step-10 `coercible` gate removed (B10); R12/R13/R14 B8's refusal removed at validate / prepare / runtime; R4' `satisfies` `Eq` tolerant (B1); J228/J244 re-anchored.
Audit (verification, not tests): `f64::EPSILON` double site → the Kernel function; grep every `Coercion {` constructor for `applied`≈`requested` before refusing (refuse, not drop, if none).

## C. Providers end to end (one Spec Run per Provider; one Mock Session update)
`crates/ezsdr-acceptance/tests/v58.rs` (Mock) and `tests/uhd.rs` (UHD on FakeDevice).
| # | Test | Asserts | Catches |
|---|---|---|---|
| C1 | `…_a_nearby_rate_and_a_stepped_value_under_reject` (Mock; UHD) | Spec with rate `1/(11/200e6)` and frequency `0.1·3·1e9` under `reject` (defaults): completes; `prepare.reports[radio].effective` rate and frequency bit-exact g; `coercions_preview` empty; `manifest.spec.body` keeps v; UHD: the FakeDevice `apply` trace records g for rate and frequency (the requested settings before clipping), never v | probe's `Failed{Prepare}`; unsnapped `Range` value; device receiving v |
| C2 | `…_one_beyond_the_tolerance` (Mock, accept; reject refused at Validate) | 1e-9 off: one coercion, effective g; reject `Failed{Validate}` | band widened |
| C3 | `…_a_session_asks_a_nearby_rate_at_connect_and_updates_a_frequency` (Mock) | connect: no warning, no coercion, `effective()` g; `SetParameter` frequency `0.1·3·1e9`: `Admitted`, no coercion, `effective()` 3e8 bit-exact, action log keeps v | Session path |

## D. M2(b) — RF envelope at the `Validate` stage only (`ezsdr-radio/src/lib.rs`)
| # | Test | Asserts | Catches |
|---|---|---|---|
| D1 | `rm_19_stage_table` (`RfEnvelopeCheck::check`) | gain `3·0.1·10` vs max 3, freq `0.1·3·1e9` vs `hi_hz` 3e8, and a value 1e-13 below `lo_hz`: no violation at Validate; violation at Prepare and Runtime; `+1e-9` over: violation at Validate; a **1-ulp reversed band** (`lo = next_up(hi)`): still the `lo_hz > hi_hz` refusal at every stage | exact at Validate; tolerant at Prepare/Runtime; the band-order check rewritten with the relation |
| D2 | `…_a_stepped_gain_at_the_edge_runs` (Mock x3xx) | gain `3·0.1·10` (grid 3.0), max 3: validate passes, effective 3.0, Run completes | Validate refusing |
| D3 | `…_ideal_gain_at_the_edge_is_refused_at_prepare` (Mock `ideal`) | applied is v itself: validate passes; Failed at `Prepare` with RM-19 | tolerance at Prepare |
| D4 | `…_ideal_runtime_update_over_the_limit_is_refused` (Mock `ideal` Session, TX enabled, gain 3.0, max 3.0) | update `next_up(3.0)`: RM-19 violation, zero dispatched, `effective()` gain unchanged | runtime using Validate's tolerance, or the old configuration |
Rows: R21 Validate gate removed (D1); R22 relation removed from band/gain comparison (D1).

## E. Python (S8)
`test_connect_with_a_rate_one_ulp_off_a_grid_point`: `connect(rx=Stream(sample_rate=1/(11/200e6)))` → `effective` `200e6/11`, no warning, and the Manifest's implicit Spec still holds v (so client rounding cannot pass).

## Verification only
Existing suite incl. `sb_44_a_coercion_is_charged_only_to_the_resource_it_was_computed_for`, `ma_12_*`, `sb_46_*`, `rm_08_*` (`Grid::contains/nearest/at_or_*` unchanged: called by frozen `measurement.rs`), `rm_30_coerce_cases`, `mr_06_*`, `ur_11_*`; rows re-anchored by the edit must produce the same program (rules.py). m5 (`pick_node` exact) is a spec note.
