# S3 brief: the built-in stages `iq_imbalance`, `dc_offset`, `pa_table`, `fir`, `dc_notch` (plan 36 §18)

Tree: /home/komatsu/local_work/Ez-SDRv4, branch `work/sim-s3`. Not risky (no queue, deadline, identity, lifecycle or FFI change), so no test-plan review.
Design: `plan/maintenance/36-sim-impairments.md` §6.1, §6.3, §7.2, §9, §10. Specs: CH-13 (`design/11`), MR-44 (`design/09`), KL-17/KL-68.
Abbreviations: S = `crates/ezsdr-sim/src`, M = `crates/ezsdr-mock-radio/src/lib.rs`.

## 1. Shapes (all closed; `source?: string` on each; every refusal is `CH-13: <path>…` in the style of `gain_table`'s)

| model | side | keys |
|---|---|---|
| `iq_imbalance` | tx, rx | `lookup`, `points: [{frequency_hz, amplitude_db, phase_deg}]` |
| `dc_offset` | tx only | `lookup`, `points: [{frequency_hz, offset: [re, im]}]` |
| `pa_table` | tx only | `lookup`, `points: [{frequency_hz, gain_db, rows: [[in_dbfs, gain_db, phase_deg], …]}]` |
| `fir` | tx, rx | `lookup`, `center?` (integer, default 0), `points: [{rate_hz, frequency_hz, taps: [[re, im], …]}]` |
| `dc_notch` | rx only | none |

- `lookup` is required where there are `points`; `points` non-empty. Frequencies are compared rounded to 1 Hz, as in `gain_table`. Every number finite. dB values in −400..=400 (`amplitude_db`, `gain_db`, each row's `in_dbfs` and gain). `offset` parts in −1..=1.
- Axes: `frequency_hz` for `iq_imbalance` and `dc_offset`; `frequency_hz` × `gain_db` rectangular for `pa_table`; `fir`: for each rounded `rate_hz` its own `frequency_hz` axis (rates may have different frequencies). Duplicates refused.
- `pa_table` rows: 2 or more, `in_dbfs` strictly increasing within a point; points may have different `in_dbfs` columns.
- `fir`: `rate_hz` rounds to ≥ 1; 1..=1024 taps, the same count at every point of one rate; `0 <= center < ` the tap count of every point; on rx `center` must be 0 ("a receive fir is causal: center must be 0").
- A stage on the wrong side: `CH-13: <path>: model dc_notch is a receive stage; put it in a channel of rx` (and the transmit twin).
- `version` is an unknown key of a built-in, as for `gain_table`. A built-in id is never in an extra table.

## 2. What each does (f64, `Iq`)

- `iq_imbalance` (MATLAB `iqimbal`): `A = amplitude_db`, `P = phase_deg·π/180`; `y = re(x)·10^(A/40)·e^{−jP/2} + j·im(x)·10^(−A/40)·e^{jP/2}`. `linear` interpolates dB linearly and degrees by the short arc (reuse `interpolate_deg`).
- `dc_offset`: `y = x + offset`, interpolated by component. Only inside a burst (Ceiling).
- `pa_table`, after the radio's gain: for a point with gain `g_pt` and the channel's gain `g`, `u_dB = 20·log10|x| + (g − g_pt)`; the row's gain `G` and phase `Φ` are linear in `u_dB` between rows; below the first row, and for `x = 0`, the first row's. Above the last row the OUTPUT amplitude is held: `G = G_last − (u_dB − in_last)`, `Φ = Φ_last` (saturation). `y_pt = x·10^{G/20}·e^{jΦ}`. `nearest` takes the nearest point; `linear` is the bilinear sum of the neighbour points' `y_pt`. The radio's gain itself is applied at radiation as today.
- `fir`: `y[n] = Σ_i h[i]·x[n + center − i]`. The taps are those of the stage's rate (`rate_key(begin.rate)` equals the rounded `rate_hz`); no such rate: samples pass unchanged and the lookup's class is `Outside`. Between frequencies `linear` interpolates each tap by component.
  - Transmit: over the whole burst. Outside a finite burst `x` is 0, the output has the input's length, the tail after the burst is cut (Ceiling). For a repeat of period L the index is taken modulo L (exact periodic steady state, no warm-up, also for taps > L).
  - Receive: causal; the history persists across `process` calls and is cleared at every `begin`.
- `dc_notch`: `y = x − s; s += α·y`, `α = min(1, 1/(τ·rate))`, `τ = 2^20 / 200e6 s`. `s` starts 0 when the stage is made, is NOT reset by any `begin` (Start, Overrun, Gap); `begin` only sets α.

## 3. Code

- S/radios.rs: one enum `BuiltIn { GainTable(..), IqImbalance(..), DcOffset(..), PaTable(..), Fir(..), DcNotch }` with `id()`, and `class(rate_key, frequency_hz, gain_db) -> Class` (`Exact` for `dc_notch`). `StageSpec` becomes `BuiltIn { stage: BuiltIn, value }` and `Other { .. }` (replace `StageSpec::GainTable`; update its tests). Share the axis helpers (`bracket`, `nearest_index`, `linear_axis`, `interpolate`, `interpolate_deg`, `first_duplicate`, `axes_of`) rather than copying them; generalise them only as far as needed. The reader must know the side: pass the direction to `parse_stages`. `GainTable`'s own API, bits and texts do not change.
- S/stage.rs: `builtin()` lists all six (order: gain_table, iq_imbalance, dc_offset, pa_table, fir, dc_notch); `from_built_in(Arc<BuiltIn>) -> Box<dyn Stage>` replaces `from_gain_table`. `make` of a built-in from JSON goes through the same parser, with the direction of its `StageContext`; a `fir` with `center > 0` is refused by `make` ("the radio applies a fir with a center over a whole burst"), because a `Stage` is causal. A `Fir` has a pub method that convolves a whole buffer (`repeat: bool`).
- M: `StageDef.table` / `RxStage.table` become `built_in: Option<Arc<BuiltIn>>`; the lookup counts use `BuiltIn::class` with the stream's rate (transmit: pass the rate to `count_tx_lookups`; receive: `begin`'s rate), still once per accepted burst and per receive Start only.
- M `run_chain` / `apply_tx_stages`: take the channel's samples into one `Vec<Iq>`; split the chain at its `fir`s; each run of other stages goes chunk by chunk with `periods` from THAT run's memory (a chain without a `fir` is one run: same bits and same calls as today); each `fir` convolves the buffer. Non-finite checks after every stage, the f32 cast check at the end naming the last stage, error indexes are chain indexes. Read a chunk, then on the last period overwrite it in place.
- `schemas/sim/radios.v1.json` is regenerated by the repo's schema tool (find how `schema_freeze`/`check_committed` tells you to); the stage `oneOf` gets a closed branch per built-in with the ranges of §1 that JSON Schema can state. No version bump, no SCHEMA_CHANGELOG entry.
- `--list-stages` output and its tests (`ezsdr-server/src/process.rs`, `tests/protocol.rs`, Python `test_example_server.py`) gain the five lines.

## 4. Specs and limitations (same style as the neighbours; normative text only)

CH-13 (shapes, refusals, formulas, `linear` of each, `class`), MR-44 (chain split at a `fir`; counts for every built-in with points), one `2027-01-01` row in each Changes table, *Test:* lines. KNOWN_LIMITATIONS: one new KL (next free number, in the summary table too) for: without `dc_notch` the Mock keeps the DC an X310 removes; the notch is at the output's DC and starts from 0 (about 5 ms transient at the Run's first start); on LFRX/BasicRX write it only at tune 0; a transmit stage (`fir` and a user stage) has no tail after a burst and a new burst starts without the previous one's memory; `dc_offset` radiates only inside a burst; PA regrowth folds at the transmit rate (KL-17). KL-68: it already calls the stages provisional; extend only if it lists them.

## 5. Tests (each must be able to fail: show one mutant per row of §6 killed by reasoning, do NOT run mutate.py)

`ezsdr-sim/tests/sim_radios.rs`, prefix `ch_13_s3_`:
1. reader accepts each shape on each allowed side, and keeps `value`; refuses, with the exact text, every condition of §1; the schema accepts/refuses the same documents where it can.
2. `iq_imbalance`: hand values, and a tone at +f gives an image at −f whose level equals the formula `|K2/K1|`; 0 dB, 0° is the identity by value.
3. `dc_offset`: hand value, interpolation by component.
4. `pa_table`: hand values between rows; below the first row; output held above the last; the channel's gain moves the operating point; four-point bilinear with different `in_dbfs` columns against an independent reference; zero sample gives zero.
5. `fir`: against a direct-form reference written in the test: random taps, center 0..taps, finite and repeat, taps > L; streaming receive in random chunks equals the whole; history cleared at begin; unknown rate passes through and is `Outside`; tap interpolation.
6. `dc_notch`: a constant decays as `(1−α)^n`; a tone far from DC keeps its level within 0.01 dB; state kept over begin(Start/Overrun/Gap); tiny rate clamps α.
`ezsdr-mock-radio/tests/mock_channel/radios.rs`, prefix `s3_`:
7. loopback of each new stage against a reference computed in the test (the rig `staged`, `stage_rig`, `loopback_burst`, `heard`).
8. a tx chain user stage with memory → `fir` (center > 0) → user stage with memory, finite and repeat, burst longer than 65 536 and shorter than the taps, equals the whole-array reference bit for bit; a non-finite stage after the `fir` is named by its chain index.
9. counts: one per burst per built-in with points, one per receive Start, none for overflow; `fir` with no matching rate counts `impairment_outside`.
10. `dc_notch` keeps its state over an overflow and a restart in the Mock.

## 6. Mutation rows (`plan/maintenance/tools/mutations.json`, ids `S3-1`…; same fields as the neighbours; anchors must match exactly once)

At least: each range and each side refusal; the sign of P and of A; the `+ (g − g_pt)` term; the held output above the last row; strict increase of rows; `center` offset in the convolution; modulo on repeat; history cleared at begin; notch state reset at begin; α's clamp; rate match; the split index in the error text; the class of `fir` on no match; counting only on Start. Existing rows whose anchor moved are re-anchored to the same mutant, never dropped.

## 7. Rules for the implementer

Read AGENTS.md first. One agent edits this tree: you. Do not commit, push, run `mutate.py`, or touch `v3/`. Build output goes to the default cargo target dir already configured. Test temp files on /tmp. `cargo fmt --all` before reporting; then `cargo clippy --workspace --all-targets`, the tests of `ezsdr-sim`, `ezsdr-mock-radio`, `ezsdr-server`, `ezsdr-acceptance`, the Python `test_example_server`, and `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base main` must pass. Comments and specs in English, only the why. No option, helper or test beyond this brief. If the brief is wrong or two parts conflict, take the smallest correct reading and say so. Report: what changed per file, test counts with failures verbatim, deviations.
