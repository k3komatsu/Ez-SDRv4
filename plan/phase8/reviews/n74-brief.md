# #74 — the implementation briefs (S1–S5)

Concatenated from the step's working files (`~/.cache/ezsdr-fixes/2026-12-04-n74/`), in step order; each part's own heading follows its file name.

---

<!-- brief-s1.md -->

## #74 S1 — the sc16 quantizer `Q` and its inverse `D` in `ezsdr-hostmem`

Main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (from main a380f339; the orchestrator made it). Edit only `crates/ezsdr-hostmem/` and
`plan/maintenance/tools/mutations.json`. Never touch `~/local_work/Ez-SDRv4-n122` (lane 2), `~/local_work/Ez-SDRv4-bench` or `v3/`. Do not commit or
push. Build with the tree's `.cargo/config.toml` (target outside the tree); temp files on /tmp; kill by PID only; never run `mutate.py` or apply a
mutant. Run `cargo fmt --all` before reporting.

**Risk: not risky** (pure functions; no caller yet — S3 is the first caller, and S1 lands with it). No test plan; self-review waived; the remaining
review is one GPT-6.1 Terra review of this diff by the orchestrator.

Background: `~/.cache/ezsdr-fixes/2026-12-04-n74/design.md` §0 item 2, §1.2, §5 (UHD v4.10.0.0 conversions) and the Orchestrator log at its end.

## What to add (in `crates/ezsdr-hostmem/src/lib.rs`, beside `write_cf32`/`read_cf32`)
- `pub const SC16_BYTES: usize = 4;`
- `pub fn quantize(x: f32) -> i16` — `Q(x) = clamp(rne(fl32(x · 32767)), −32768, 32767)`: the product in f32, `f32::round_ties_even`, then a
  saturating conversion. A NaN maps to 0 (RM-13 refuses non-finite waveforms before this is reached; say so in one doc line).
- `pub fn dequantize(q: i16) -> f32` — `D(q) = (q as f32) · (1.0f64 / 32767.0) as f32`: UHD's `sc16 → fc32` (`T(q)*T(scale)` in float with
  `scale = 1/32767.0` as a double cast to float; `uhd:host/lib/convert/convert_common.hpp:163-169`). Write the constant once.
- Slice forms for blocks: `pub fn quantize_into(src: &[f32], dst: &mut [i16])` and `pub fn dequantize_into(src: &[i16], dst: &mut [f32])`
  (equal lengths, panic otherwise — a programming error), plain loops over the scalar forms that the compiler can vectorize (no `unsafe`, no SIMD
  intrinsics, no new dependency).
- Doc comments cite the rule as "#74 (RM-2/RM-13 text lands with S3)"; one line each, no rationale.

## Tests (in the crate's own test module or `tests/`)
1. `Q(D(q)) == q` for all 65 536 codes.
2. `D` equals the UHD formula written independently in the test (`q as f32 * (1.0f64/32767.0) as f32`), all 65 536 codes, bitwise (`to_bits`).
3. Ties: a value whose f32 product is exactly n + 0.5 rounds to even (find two such inputs, one with n even and one odd, and assert both; e.g.
   `x = (n as f32 + 0.5) / 32767.0` only if the product is exact — check `fl32(x·32767) == n + 0.5` in the test before asserting).
4. Saturation: `Q` of ±2, ±1e30, ±f32::MAX, ±INFINITY → 32767 / −32768; `Q(−1.0000305) == −32768`; `Q(1.0) == 32767`; `Q(0.5) == 16384`.
5. `Q(−0.0) == 0`, `Q(NaN) == 0`.
6. The slice forms equal the scalar forms element-wise on a vector covering the cases above, and panic on unequal lengths.

## Mutation rows (`plan/maintenance/tools/mutations.json`, ids `N74S1-1` …; Rust token anchors, the smallest unique text; each names its killer)
One per decision: rne (→ `round`), the 32767 scale in `Q`, the clamp bounds, the `D` constant (→ 1/32768), and each slice form delegating to its
scalar form. Insert rows textually (do not re-serialise the file; keep its indentation). `python3 plan/maintenance/tools/rules.py --base a380f339`
must pass.

## Report (at most 20 lines)
Files changed, tests added and their result (`cargo test -p ezsdr-hostmem`), `cargo clippy -p ezsdr-hostmem --all-targets -- -D warnings`, `rules.py`,
the rows added with their killers. Note anything in the design that turned out false.

---

<!-- brief-s2-plan.md -->

## #74 S2 — two receive views per stream, `rx<k>` (cf32) and `rx<k>_sc16` (sc16) — phase A: test plan only

**Where things stand.** Main tree `~/local_work/Ez-SDRv4`, branch `work/n74`. S1, S3 and S5 are committed there:
- S3: the UHD Module runs sc16 inside.
- S5: the Mock models the sc16 wire.

A dry gate of the branch passed on 2026-12-05. S3 still waits for its bench smoke before landing, so S2 stacks on the branch.

**Phase A is read only.** Write nothing in the tree. Your only output is `test-plan-s2.md` in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`. While you work:
- Never touch `v3/` or another worktree.
- If you need a build, set `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`.
- Before each build session in a copy, run `find <copy> -type f -exec touch {} +` (AGENTS §7).
- Temp files go on /tmp. Kill processes by PID only. Run no mutation tools.

**Risk: risky** (AGENTS §9 step 1). S2 adds a user-visible port, changes a back-pressure rule (RM-38 across a stream's views), and crosses the fake/hardware boundary. Steps 2–3 apply.

## Read first
- In the work dir, from `design.md`:
  - §1.1 Receive, §1.2 Scale, §1.4 (Manifest, SigMF, protocol).
  - §4 rows RM-2, RM-29, RM-38, UR-3, UR-12, MR-13.
  - §6 S2 row.
  - **The Orchestrator log.** It overrides the body. What it settles:
    - D2: the views are chosen by port name. There is no format key. The name is `rx<k>_sc16`.
    - D1 re-decided: the order is S3 → S5 → S2 → S4, so **the UHD sc16 view is the device codes directly**, not "Q of UHD's fc32". The interim path and E2 are dropped.
    - D3 (the default recorder) and its SigMF `ci16_le` are **S4's**, not S2's.
    - D4: no `raw=True` now. §1.1's Python `raw` lines are deferred (#133). S2 changes no Python API.
- Also in the work dir: `fable-review.md`, `sol-s3-dispositions.md` and `sol-s5-dispositions.md`, for what the earlier steps did and the test oracle lessons (an independent Q/D in tests; read a draining capture once; assert lengths before per-sample loops).
- In the tree:
  - The `ezsdr-radio` port tree and `rx_link` refusal.
  - The UHD Provider's port lookups (`crates/ezsdr-radio-uhd/src/provider/mod.rs`, search `rx_link`/port names).
  - The Mock's (`crates/ezsdr-mock-radio/src/lib.rs`, search the `rx` port lookup).
  - The host pools (`ezsdr-hostmem`).
  - The capture sink (`ezsdr-sink-capture`), with its sc16 contract handling, if any.
  - Kernel contracts (`crates/ezsdr-kernel/src/contract.rs`) and SC-3/SC-4 in `design/02-*`.

## Sequences the plan must cover (expected result; basis VERIFIED/INFERRED)
1. **Both views on each Provider.** On the Mock and on the UHD FakeDevice, `rx<k>` and `rx<k>_sc16` of one stream deliver the same samples. Assert all of the following:
   - `cf32 == D(sc16)` bit for bit;
   - the headers are equal except for the contract (ticks, len, channels, flags, gaps);
   - an unlinked view produces nothing (no pool use, no blocks).
2. **RM-38 across views.** A `Block` link must be its stream's only link across both views. The refusal holds on both Providers and is raised at the same point as today's. Drop-class links on both views at once are admitted.
3. **Equal gaps, flags and events across views.** Under overflow (RM-17), discard (RM-38) and a stall on one view's consumer: the other view sees the same gap and flag. Stats and events stay per stream (`<device>/rx/s<k>`), not doubled.
4. **The SC-3 refusal.** A link from `rx<k>_sc16` to a cf32 port, and from `rx<k>` to an sc16 port, is refused, with today's message family.
5. **Multi-channel and multi-stream.** Channel interleave in the sc16 view is as HD-3 writes it, and stream k maps to `rx<k>_sc16`. Cover both devices of a bundle if that path exists.
6. **The capture sink** records an sc16 feed correctly, if S2 makes it reachable (the default recorder is S4's). If it is not reachable in S2, say so.
7. **The hardware test.** An `#[ignore]` X310 test reading both views, with its FakeDevice rehearsal in the default suite (AGENTS §9 "Hardware tests"). It must keep GZ-8: every hardware test lives in `tests/hardware.rs` with the exact ignore text `needs a USRP: see plan/phase7/bench.md`, and no other test file names `EZSDR_UHD_ARGS`.
8. **Spec text** for RM-2, RM-29, RM-38, UR-3, UR-12, MR-13, and any other `design/` sentence or KNOWN_LIMITATIONS entry that S2 makes false, in DA-1 format. Python/EA text changes only if S2 makes it false.
9. **Unchanged:** the cf32 path's values and the existing suites.

## The plan must give
- **For each sequence:**
  - the test (file, name, new or changed);
  - what it asserts;
  - how it observes it (a draining capture is read once, and lengths are asserted before loops);
  - the wrong implementation that fails it;
  - its timing dependence (no wall-clock oracle).
- **Mutation rows** (`N74S2-`; Rust token anchors with the smallest unique text; each names its killer) for:
  - the view lookup on each Provider;
  - the D on the cf32 view;
  - the RM-38 across-views refusal;
  - the SC-3 refusal;
  - the shared gap/flag path.
- Existing rows whose anchor S2 changes.
- **A size estimate** and a split into sub-steps that each leave the tree green (≈ 1500 lines each).
- **Design choices you assume**, each marked for the orchestrator. In particular, say where the D for the cf32 view runs when both views are linked (once per block, not per view), and how the pools are owned (one per view).

Report in at most 40 lines when `test-plan-s2.md` is written.

---

<!-- brief-s2a.md -->

## #74 S2 — two receive views per stream — phase B: implementation, sub-step S2a

You are the implementer (AGENTS §9).

**Where.** The main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (HEAD a49dc247): S1, S3 (UHD runs sc16 inside, waits for its bench
smoke) and S5 (the Mock models the sc16 wire) are committed. S2 stacks on them.

**Risk: risky.** A user-visible port, a back-pressure rule across views (RM-38), the fake/hardware boundary.

**Reviews and commits.** Self-review is waived for a Sonnet implementer. After you report, fresh reviewers look at S2a and the orchestrator
commits it. **Do not commit or push.**

## Read first, in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`
1. `test-plan-s2.md` (the plan; §0 census, §6 split, §7 choices).
2. `s2-plan-dispositions.md`, both tables. It **overrides the plan** where they differ (M1–M8, m1–m2, R1–R8). Write the adopted findings'
   tests failing-first where practical.
3. `design.md` §1.1, §1.2, §4 rows and the Orchestrator log (D1 re-decided, D2, D3/D4 not in S2).
4. `sol-s5-dispositions.md` for the test-oracle lessons: Q/D written independently in tests; a draining capture (`radio.received`, a link
   queue) is read once; lengths asserted before per-sample loops.

## Rules
- Run `cargo fmt --all` before you report. Run `cargo test --workspace` (not one package: S3 broke GZ-8 that way) and `cargo clippy
  --workspace --all-targets` before you report; builds use the tree's own config (target outside the tree). Temp files on /tmp. Kill by PID.
- **No mutation tools.** No `mutate.py`, no `remote_mutate.py`, no applying a mutant. You write rows in
  `plan/maintenance/tools/mutations.json` (append only, existing layout; retarget rows in place). Each new row names its killer test.
  `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps, no `SCHEMA_CHANGELOG`. Never touch `v3/` or another worktree. No wall-clock oracle in a new test.
- Python: `~/.cache/ezsdr-venv/bin/python`, `PYTHONDONTWRITEBYTECODE=1`, `EZSDR_SERVER` = the `ezsdr-server` built from this tree;
  `python -m unittest discover -s tests` from `python/` — run it only if S2a changes anything Python observes (the port list, Manifest).
- GZ-8: every hardware test only in `crates/ezsdr-radio-uhd/tests/hardware.rs` with the exact ignore line; no other file names
  `EZSDR_UHD_ARGS` (not even in a comment).
- You may hand purely mechanical bulk edits to Go DeepSeek per `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt` (foreground; say what).

## This run: sub-step S2a
Plan §6 row S2a, as amended:
- **Step 0:** the census (plan §T9: expected red set) and the M1/R3 row grep; list both in the report.
- `ezsdr-radio`: one `rx_view_of`/`rx_port` (A1), the tree with both views per stream in order `rx0, rx0_sc16, rx1, …` (A2), RM-38
  across a stream's views with `REASON = "RM-38: a Block link must be its receive stream's only link"` (A3 — the owner has not yet
  answered; write it this way, keep the string in one constant so it is a one-line change).
- `ezsdr-hostmem` `write_sc16`/`read_sc16`.
- **Both Providers' production:** lookups, `links16`, one `linked(k)` per Provider that every gate calls (R7: Mock `lib.rs:1062, 1402,
  2443`; UHD `control.rs:236`, `mod.rs:748, 802`), one pool per view (Mock sc16 slot `block_len·2·ch·4`, R2; UHD pool on `Rx`, R4), the
  publish of two views (A6 as amended by M5a: the Mock RX path keeps the code until view construction, `D` only when cf32 is linked; one
  header cloned with the contract replaced; one block per view shared by its links), no stat doubled (A9).
- The existing-test fixes the change forces; every row whose anchor/filter/test name S2a changes, retargeted in S2a (M1, R3).
- Tests: Mock 1a–1e, 1h (Mock), 2a, 3c (Mock), 4a, 5a, 5b (M6), the Mock half of M2 (sc16-only restart with a channel model, R7), the
  `rx_view_of` and Mock pool tests; the Mock rows (view lookup, D on cf32 view, RM-38 across views, Mock `linked`, BPS with its R2 killer).
- UHD tests, parity, T7, views.rs and spec text are S2b/S2c — but S2a must leave `cargo test --workspace` green, so fix any UHD/parity
  test the tree change breaks.

## Report (≤ 40 lines)
Files with line counts; tests added or changed; rows added or retargeted (ids); results of every command; every departure from the plan or
dispositions and why; open points.

---

<!-- brief-s2b.md -->

## #74 S2 — two receive views per stream — phase B: implementation, sub-step S2b

You are the implementer (AGENTS §9).

**Where.** The main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (HEAD 43fe8250, which holds S2a): S1, S3 (UHD runs sc16 inside, waits for its bench
smoke) and S5 (the Mock models the sc16 wire) are committed. S2 stacks on them.

**Risk: risky.** A user-visible port, a back-pressure rule across views (RM-38), the fake/hardware boundary.

**Reviews and commits.** Self-review is waived for a Sonnet implementer. After you report, fresh reviewers look at S2a and the orchestrator
commits it. **Do not commit or push.**

## Read first, in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`
1. `test-plan-s2.md` (the plan; §0 census, §6 split, §7 choices).
2. `s2-plan-dispositions.md`, both tables. It **overrides the plan** where they differ (M1–M8, m1–m2, R1–R8). Write the adopted findings'
   tests failing-first where practical.
3. `design.md` §1.1, §1.2, §4 rows and the Orchestrator log (D1 re-decided, D2, D3/D4 not in S2).
4. `sol-s5-dispositions.md` for the test-oracle lessons: Q/D written independently in tests; a draining capture (`radio.received`, a link
   queue) is read once; lengths asserted before per-sample loops.

## Rules
- Run `cargo fmt --all` before you report. Run `cargo test --workspace` (not one package: S3 broke GZ-8 that way) and `cargo clippy
  --workspace --all-targets` before you report; builds use the tree's own config (target outside the tree). Temp files on /tmp. Kill by PID.
- **No mutation tools.** No `mutate.py`, no `remote_mutate.py`, no applying a mutant. You write rows in
  `plan/maintenance/tools/mutations.json` (append only, existing layout; retarget rows in place). Each new row names its killer test.
  `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps, no `SCHEMA_CHANGELOG`. Never touch `v3/` or another worktree. No wall-clock oracle in a new test.
- Python: `~/.cache/ezsdr-venv/bin/python`, `PYTHONDONTWRITEBYTECODE=1`, `EZSDR_SERVER` = the `ezsdr-server` built from this tree;
  `python -m unittest discover -s tests` from `python/` — run it only if S2a changes anything Python observes (the port list, Manifest).
- GZ-8: every hardware test only in `crates/ezsdr-radio-uhd/tests/hardware.rs` with the exact ignore line; no other file names
  `EZSDR_UHD_ARGS` (not even in a comment).
- You may hand purely mechanical bulk edits to Go DeepSeek per `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt` (foreground; say what).

## This run: sub-step S2b
S2a (commit 43fe8250) did the production on both Providers and the Mock tests; read its dispositions `review-s2a-dispositions.md`
(O-n1: the UHD block-refusal row is now once per block — S2b tests it). Plan §6 row S2b, as amended by `s2-plan-dispositions.md`:
- UHD tests 1f, 1g (claim narrowed by M5b: one block per view shared by its links), 1h (UHD), 2b, 3c (UHD), 5c (M4: sc16 header contract
  and independently decoded payload), 5d, 5e (M6/R5: distinct per-channel vectors via a per-channel TX loopback in `fake.rs`), the UHD
  half of M2 (R1: sc16-only stream, Stop, booked `start_rx` → a second `rx_start` at the restart origin, a second clock registration,
  device codes after T on the sc16 link; `rx_open` stays 1), UHD pool observations (M4/R4: a `#[cfg(test)]` accessor on `Rx`; only cf32,
  only sc16, both), and the once-per-block `rx_block_refused` row (O-n1) with one view and with both views refusing.
- Parity 2c, 2d, 3a, 3b with `rx_fault_pair_ports`; T3 compares complete headers within a Provider and across Providers at a common cut
  or through the expected jump fields (m1).
- T7: `hw_n74_s2_both_views` in `tests/hardware.rs` (GZ-8), `rehearse_two_views`/`TwoViewReport`/`two_view_verdict` in
  `tests/common/sc16.rs` with `nonzero` required (M8), the Fake rehearsal in the default suite, the boundary tests through the real
  comparison function on synthetic captures (one LSB off, missing bytes, changed continuity, all-zero) (M8). Any capture wait waits for
  both named outputs (M7).
- UHD rows (view lookup, `linked`, the four gates if not covered by one `linked` row, D on the cf32 view, BPS with an n > block_len/2
  killer (R2), header equality, refusal-row once, pool per view), each naming its killer; parity rows as the plan lists.
- No spec text (S2c). Leave `cargo test --workspace` green.

## Report (≤ 40 lines)
Files with line counts; tests added or changed; rows added or retargeted (ids); results of every command; every departure from the plan or
dispositions and why; open points.

---

<!-- brief-s2c.md -->

## #74 S2 — two receive views per stream — phase B: implementation, sub-step S2c

You are the implementer (AGENTS §9).

**Where.** The main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (HEAD faa1f9e9, which holds S2a and S2b): S1, S3 (UHD runs sc16 inside, waits for its bench
smoke) and S5 (the Mock models the sc16 wire) are committed. S2 stacks on them.

**Risk: risky.** A user-visible port, a back-pressure rule across views (RM-38), the fake/hardware boundary.

**Reviews and commits.** Self-review is waived for a Sonnet implementer. After you report, fresh reviewers look at S2a and the orchestrator
commits it. **Do not commit or push.**

## Read first, in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`
1. `test-plan-s2.md` (the plan; §0 census, §6 split, §7 choices).
2. `s2-plan-dispositions.md`, both tables. It **overrides the plan** where they differ (M1–M8, m1–m2, R1–R8). Write the adopted findings'
   tests failing-first where practical.
3. `design.md` §1.1, §1.2, §4 rows and the Orchestrator log (D1 re-decided, D2, D3/D4 not in S2).
4. `sol-s5-dispositions.md` for the test-oracle lessons: Q/D written independently in tests; a draining capture (`radio.received`, a link
   queue) is read once; lengths asserted before per-sample loops.

## Rules
- Run `cargo fmt --all` before you report. Run `cargo test --workspace` (not one package: S3 broke GZ-8 that way) and `cargo clippy
  --workspace --all-targets` before you report; builds use the tree's own config (target outside the tree). Temp files on /tmp. Kill by PID.
- **No mutation tools.** No `mutate.py`, no `remote_mutate.py`, no applying a mutant. You write rows in
  `plan/maintenance/tools/mutations.json` (append only, existing layout; retarget rows in place). Each new row names its killer test.
  `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps, no `SCHEMA_CHANGELOG`. Never touch `v3/` or another worktree. No wall-clock oracle in a new test.
- Python: `~/.cache/ezsdr-venv/bin/python`, `PYTHONDONTWRITEBYTECODE=1`, `EZSDR_SERVER` = the `ezsdr-server` built from this tree;
  `python -m unittest discover -s tests` from `python/` — run it only if S2a changes anything Python observes (the port list, Manifest).
- GZ-8: every hardware test only in `crates/ezsdr-radio-uhd/tests/hardware.rs` with the exact ignore line; no other file names
  `EZSDR_UHD_ARGS` (not even in a comment).
- You may hand purely mechanical bulk edits to Go DeepSeek per `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt` (foreground; say what).

## This run: sub-step S2c (the last of S2)
S2a (43fe8250) and S2b (faa1f9e9) are committed; read `review-s2a-dispositions.md` and `review-s2b-dispositions.md` for what they left
to S2c. Plan §6 row S2c, as amended by `s2-plan-dispositions.md`:
- `crates/ezsdr-acceptance/tests/views.rs` (no `EZSDR_UHD_ARGS`): 4b (SC-3 both directions, at `Stage::Validate`, reason names both
  contract ids), 4c, 6a (M7: SigMF `core:datatype` `ci16_le`, a two-channel sample-interleaved byte oracle, sizes 8N/4N asserted before
  reading; plus the S2a T-m3 deferral: the cf32 capture's bytes and `ContentHash` equal with and without the sc16 recorder), 6b (M7/R6:
  each artifact's gap cause `GapCause::OverflowRestart` and loss, not only first/len). Any wait for captures waits for both outputs.
- Rows: the SC-3 admission-bypass row with 4b as killer (m2); the sc16 `RxView::bytes_per_sample` 4 → 8 row (S2a departure 2) with
  6a's size assertion as killer; any other row the plan's S2c list names.
- **Spec text (T8)** in DA-1 format (`design/` normative lines only, `*Test:*` last, rationale in each spec's closing Changes table; rule
  ids never renumbered): RM-2, RM-29 (+ the tree diagram line), RM-38, UR-3, UR-12, UR-17, UR-34, MR-7 step 7, MR-13, MR-14, MR-19,
  MR-39 and the §6 rows the plan lists, and the half-renamed sentences S2a left (O-m4: design/07 RM-38 "port's only link", design/09:109,
  MR-19). The RM-38 reason stays "receive stream's only link" (the owner's wording is still pending; keep it in one place in the text so
  it is a one-line change). Search `design/`, `KNOWN_LIMITATIONS.md`, `python/` docs and `EA-*` text for every other sentence S2 makes
  false (a stream has one receive port; `rx<k>` is the only receive port name) and list the search and each hit in the report; fix those
  in `design/` and KNOWN_LIMITATIONS only if the fix is a fact, and list any that would change a user-facing promise instead of editing it.
- `rules.py --base 3f811470 --renames …/s2-renames.txt` must report 0 (it checks the spec format and that cited tests exist).

## Report (≤ 40 lines)
Files with line counts; tests added or changed; rows added or retargeted (ids); spec rules changed; the false-sentence search and its hits;
results of every command; every departure from the plan or dispositions and why; open points.

---

<!-- brief-s3-plan.md -->

## #74 S3 — the UHD Module runs sc16 inside — phase A: test plan only

Main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (S1 committed there as 2fd3e1a6: `quantize`, `dequantize`, `quantize_into`,
`dequantize_into`, `SC16_BYTES` in `crates/ezsdr-hostmem/src/lib.rs`). **Phase A is read only**: write nothing in any tree; never touch
`~/local_work/Ez-SDRv4-n122` (lane 2, #122) or `v3/`. Work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`; write `test-plan-s3.md` there. Builds only
with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0` if you need one; temp files on /tmp; kill by PID only; no
mutation tools. The implementation (phase B) waits until #122 has landed: #122 edits `crates/ezsdr-radio-uhd/src/provider/mod.rs` (a
`check_selector` extracted from `UhdRadio::from_binding`) and `crates/ezsdr-radio/src/channels.rs` (a stream/channel count function), so name
any S3 edit to those two files separately in the plan.

**Risk: risky** (AGENTS §9 step 1): it changes ownership across the FFI (the element type UHD writes into and reads from) and the boundary between
the FakeDevice and the hardware it stands for. Steps 2–3 apply.

## Read first
- `design.md` in the work dir: §0, §1.2, §1.3, §4 (rows UR-3, U11, RM-13), §5 (UHD evidence), §6 (S3 row) and the **Orchestrator log** at the end
  (it overrides the body: the order is S3 → S5 → S2 → S4, so S3 adds **no** `rx<k>_sc16` port; D6: waveforms stay cf32; D8: a hardware smoke gates
  S3's landing). `fable-review.md` Major 3 and its notes on S3.
- `crates/ezsdr-radio-uhd/src/{device.rs (Iq = [f32; 2] at :17), uhd.rs (stream_args at :533, recv/send FFI), bundle.rs, provider/{rx,tx,core,
  core/t3}.rs}`, the FakeDevice, `tests/{fake.rs, common/tone.rs, common/bench1115.rs, hardware.rs}`, `crates/ezsdr-acceptance/tests/{parity.rs,
  o1_oracle.rs, oracle/mod.rs}`; `design/18-uhd-radio.md` UR-3, U11; `design/07-radio-model.md` RM-13.

## The decided design (owner D1–D9 and the orchestrator; do not reopen — raise a concrete counterexample if you find one)
- The device-facing sample type becomes sc16 (`[i16; 2]`, 4 B). **One definition** pairs the UHD `cpu_format` string with the element type, and a
  compile-time assertion ties `size_of` of the element to the format (Fable Major 3); `stream_args` takes the string from it (no literal `"fc32"`).
- Receive: the cf32 port `rx<k>` carries `dequantize` of the device codes — bit for bit what UHD's fc32 conversion gives today (E0).
- Transmit: a waveform stays cf32 (RM-13). It is quantized **once, at booking**, with `quantize`; repeats and held bursts are kept as sc16.
  UHD no longer converts. The recovery flush (T3, four zeros) and any other synthetic send are sc16.
- The FakeDevice works in sc16 (what it records as sent and what it delivers as received).
- Spec text: UR-3 (`cpu_format` sc16 inside; the wire unchanged), U11 (resolved by #74; the views come at S2), RM-13 (each component is sent as
  `Q(x)`; no new refusal). DA-1 format. List every other `design/` sentence S3 makes false.
- A hardware smoke gates the landing (D8): receive only, both X300s, 1 and 200 MS/s, values on the sc16 grid and no drops; then one TX loopback
  after the owner's attenuator check. It is an `#[ignore]` test with a FakeDevice rehearsal in the default suite (AGENTS §9 "Hardware tests").

## Sequences the plan must cover (expected result; basis VERIFIED/INFERRED)
1. Receive on the FakeDevice: device codes q → `rx<k>` values == `dequantize(q)` bitwise, including −32768 and 32767; gaps, flags and ticks unchanged.
2. Transmit: a booked cf32 burst → the FakeDevice records `quantize(x)` codes; for x = `dequantize(q)` the codes equal q for every q (exactness);
   saturation beyond ±1; a repeat and a repeat switch carry the same codes; the T3 flush sends four sc16 zeros.
3. Quantization happens once at booking: no per-send conversion (observe through a counter or the stored type, not timing).
4. The pairing: the string passed to UHD is the one the pairing names, and the element size matches it (compile-time assert + a unit test on
   `stream_args`); no other `"fc32"` remains in `uhd.rs` (source scan, as the crate's existing scans).
5. Every FFI buffer size and pointer stride uses the element's size (audit every `size_of`, `* 8`, `CF32_BYTES`, `len * 2` in the crate).
6. Hardware-test audit (AGENTS §9 step 1): every test whose expectation computes f32 sample values from a rule (`tests/common/tone.rs`,
   `bench1115.rs`, `hardware.rs`, `fake.rs`, the acceptance `parity.rs`/oracle) — table: test, expectation, still right / fixed / cannot tell.
7. The D8 smoke test: its `#[ignore]` form and its FakeDevice rehearsal that books the same grid check on both sides.
8. Unchanged: the Mock (S5), every other Provider, the Kernel, the full existing suite.

## The plan must give
- For each sequence: the test (file, name, new or changed), what it asserts (1–2 asserts), how it observes it, the wrong implementation that fails
  it, its timing dependence (none; no wall-clock oracle).
- Mutation rows (prefix `N74S3-`; Rust token anchors, the smallest unique text; each names its killer): the pairing's string, `dequantize` on
  receive, `quantize` at booking, the flush's zeros, a stride.
- Existing tests whose expectation changes: audit table.
- Existing mutation rows in `ezsdr-radio-uhd` whose anchor text S3 changes (they must still match exactly once, or be retargeted).
- Size estimate (production, tests), and a proposed split into sub-steps if it exceeds ~1500 lines.

Report in at most 40 lines when `test-plan-s3.md` is written.

---

<!-- brief-s3.md -->

## #74 S3 — the UHD Module runs sc16 inside — phase B: implementation (sub-steps S3a, S3b, S3c)

Main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (rebased on main bcc6e13c, which has #122; S1 is 3f811470). You are the implementer
(AGENTS §9). Risk: **risky** (ownership across the FFI; the FakeDevice/hardware boundary). Self-review is waived (Sonnet implementer);
each sub-step gets a fresh Opus + Terra review after you report, and the orchestrator commits it. **Do not commit or push.**

## Read first (in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`)
1. `test-plan-s3.md` — your accepted plan (§2 split, §3 tests, §4 stride audit, §5 hardware-test audit, §6 rows, §7 smoke, §8 spec text).
2. `s3-plan-dispositions.md` — **overrides the plan** where they differ (Sol's M1–M4 and minors, then the re-check section: scan 3a dropped,
   format asserted in each data-call test's setup, the level gate via S3c's test file on a bench branch with the 3 dB cap / INCONCLUSIVE, the
   Fake's per-channel observer for REC, native stub defaults NONE and no time spec with the buffer count passed by the test, NATIVE-ACK split
   into two rows, NATIVE-TXPTR anchored precisely or dropped with its reason).
3. `design.md` §0–§6 and its Orchestrator log (overrides the body: S3 adds no `rx<k>_sc16` port; waveforms stay cf32; D8 smoke gates landing).

## #122 changed since the plan was written
#122 landed in `crates/ezsdr-radio-uhd/src/provider/mod.rs` (`parse_binding`/`check_binding` before `from_binding`), `ezsdr-radio`'s
channel counts, `ezsdr-server`, and `python/`. Re-read any line the plan cites in those files before you edit; the plan's line numbers there
may be stale. Where #122 changed something the plan relies on, follow the code and say so in the report.

## Rules
- `cargo fmt --all` before reporting. Builds use the tree's own config (target outside the tree). Temp files on /tmp. Kill by PID only.
- **No mutation tools** (`mutate.py`, `remote_mutate.py`, applying a mutant): you write rows in `plan/maintenance/tools/mutations.json`;
  the orchestrator runs them. `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps, no `SCHEMA_CHANGELOG`. Never touch `v3/`, `~/local_work/Ez-SDRv4-bench`, or another worktree.
- Tests: `cargo test -p ezsdr-radio-uhd` (and `-p ezsdr-acceptance`, `-p ezsdr-mock-radio` where S3a touches them; `--features uhd` builds
  where the native stubs live). No wall-clock oracle in a new test.
- You may hand purely mechanical bulk edits (retyping sites) to Go DeepSeek per `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt`
  (foreground, one at a time, you read its diff and run the tests before accepting; say in the report what you handed it).

## This run: sub-step <SUB>
<TASK>

## Report (≤ 40 lines)
Files and line counts; tests added/changed with their names; rows added/retargeted (ids); `cargo test` and `rules.py` results; every place
you departed from the plan or the dispositions and why; anything #122 changed that the plan relied on; open points.

---

<!-- brief-s4.md -->

## #74 S4 — the Easy API defaults to the sc16 view — implementation (one step, not risky)

You are the implementer (AGENTS §9).

**Where.** The main tree `~/local_work/Ez-SDRv4`, branch `work/n74` (HEAD a9ee3670, which holds S1, S3, S5 and S2): S1, S3 (UHD runs sc16 inside, waits for its bench
smoke) and S5 (the Mock models the sc16 wire) are committed. S2 stacks on them.

**Risk: not risky** (AGENTS §9 step 1; the API meaning was settled by the owner in D3, D4, D6, D9). No test plan; implement directly.
Self-review is waived for a Sonnet implementer; Opus + Terra review the diff, then Sol the step. **Do not commit or push.**

## Read first, in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`
1. `design.md`: the §4 rows marked S4 (EA-9, EA-16, EA-17, EA-17b/c/d, KL-5, KL-52), the §6 S4 row, and the **Orchestrator log, which
   overrides the body**: D3 (the default recorder feeds `rx0_sc16`; `capture()` still returns complex64 with today's values; `keep=True`
   files become SigMF `ci16_le`), D4 (no `raw=True`; int16 through `Session.read` + `np.frombuffer(…, "<i2")`, #133), **D6 (no dtype
   sniffing: waveforms stay complex only, integer arrays keep today's meaning; EA-16 gains one line: codes q are sent exactly as q/32767,
   checked for all 65 536 codes; no `from_sc16`, no sc16 upload format — §1.3's int16-waveform lines are void)**, D9 (KL-5's disk sentence
   and KL-52 change; KL-5's transmit Ceiling does not; KL-16 gains nothing), and Fable's minor: bytes per sample come from the feed's port
   name (or the artifact's contract), not from `size_bytes`.
2. `review-s2c-dispositions.md` T-M3 (EA-17's reason already corrected in S2c) and `sol-s5-dispositions.md` (test-oracle lessons: Q/D
   written independently in tests; a draining capture read once; lengths asserted before per-sample loops).
3. In the tree: `crates/ezsdr-server/src/catalogue.rs` (the default recorder's feed), `python/ezsdr/session.py` (the recorder lookup by
   `rx{k}`, the sample readers, `capture`, `keep=True`), `design/16-easy-api.md` (EA-9, EA-16, EA-17*), `KNOWN_LIMITATIONS.md` KL-5, KL-52,
   `python/tests/`, and the server tests that pin the catalogue.

## Rules
- Run `cargo fmt --all` before you report. Run `cargo test --workspace` (not one package: S3 broke GZ-8 that way) and `cargo clippy
  --workspace --all-targets` before you report; builds use the tree's own config (target outside the tree). Temp files on /tmp. Kill by PID.
- **No mutation tools.** No `mutate.py`, no `remote_mutate.py`, no applying a mutant. You write rows in
  `plan/maintenance/tools/mutations.json` (append only, existing layout; retarget rows in place). Each new row names its killer test.
  `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps, no `SCHEMA_CHANGELOG`. Never touch `v3/` or another worktree. No wall-clock oracle in a new test.
- Python: `~/.cache/ezsdr-venv/bin/python`, `PYTHONDONTWRITEBYTECODE=1`, `EZSDR_SERVER` = the `ezsdr-server` built from this tree;
  `python -m unittest discover -s tests` from `python/` — run it only if S2a changes anything Python observes (the port list, Manifest).
- GZ-8: every hardware test only in `crates/ezsdr-radio-uhd/tests/hardware.rs` with the exact ignore line; no other file names
  `EZSDR_UHD_ARGS` (not even in a comment).
- You may hand purely mechanical bulk edits to Go DeepSeek per `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt` (foreground; say what).

- Python suites are in scope: run `python -m unittest discover -s tests` from `python/` with the 3.14 venv, and the Python 3.9 container
  command in `handoff.md` §5.

## This run: S4
- `catalogue.rs`: the default recorder's feed `rx0` → `rx0_sc16` (EA-9). Update every test that pins it.
- Python: the recorder lookup finds a recorder fed from either view of `rx<k>` (EA-17); the sample readers take bytes per sample from the
  view (4 for `_sc16`, 8 for cf32) and turn sc16 into complex64 by `D` (`q · fl32(1/32767)` as float32, then complex64) so `capture()`
  returns today's values bit for bit; EA-17b's charge uses the view's bytes per sample; `keep=True` files are SigMF `ci16_le` (whatever the
  Sink writes; Python must not reinterpret). Tolerances: a test that compared a cf32 capture to a float oracle with `atol=1e-5` must now
  either compare exactly to `D(Q(x))` or use a tolerance ≥ half an LSB (1.53e-5) with a comment; prefer exact.
- EA-16's one line (D6): a waveform sample `q/32767` for an integer code `q` is sent as code `q` exactly; a Python test checks all 65 536
  codes round-trip through the Mock's transmit and receive at unity gain (or through `Q` directly if the Mock loopback cannot carry all
  codes at once — say which).
- Spec text: EA-9, EA-16, EA-17, EA-17b, EA-17c, EA-17d in `design/16` (DA-1 if that spec is in DA-1 form; otherwise match its current
  form; a 2026-12-05 Changes row). KL-5's disk sentence and KL-52's chunk figures in `KNOWN_LIMITATIONS.md`: **write them, and quote the
  before/after text of each KL entry verbatim in your report — the owner approves KL text before it is committed.**
- Rows (`N74S4-`): the catalogue feed, the bytes-per-sample choice in Python if the mutation tool supports Python files (exact substrings,
  AGENTS §7), the `D` scale in the Python reader; each names its killer.
- Search for every other place that assumes the default recorder is cf32 (server, Python, examples, docs, acceptance tests) and list the
  search and hits in the report.

## Report (≤ 40 lines)
Files with line counts; tests added or changed; rows (ids); KL-5 and KL-52 before/after verbatim; the search and its hits; results of every
command (Rust, both Python suites, rules.py); departures and open points.

---

<!-- brief-s5-plan.md -->

## #74 S5 — the Mock models the sc16 wire — phase A: test plan only

Main tree `~/local_work/Ez-SDRv4`, branch `work/n74`:
- S1 is 3f811470.
- S3 is b76303f6..84a7f00a, plus the bench and handoff docs. S3 waits for its bench smoke before landing.

**Phase A is read only.** Write nothing in the tree. Your only output is `test-plan-s5.md` in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`.

Rules for this phase:
- Never touch `v3/` or another worktree.
- If you need a build, use only `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`.
- Temp files go on /tmp. Kill processes by PID only.
- Run no mutation tools.

**Risk: risky** (AGENTS §9 step 1). S5 changes the boundary between the Mock and the hardware it stands for, and test oracles across crates (golden hashes of Mock Runs). Steps 2–3 apply.

## Read first
- In the work dir, `design.md`:
  - §1.2 and §1.3.
  - §4: the rows RM-13, MR-13, MR-32, MR-35, MR-36 and KL-16.
  - §5, the UHD evidence. In particular, UHD's converter gives −32768 for x ≤ −32767.5/32767.
  - §6, the S5 row.
  - The Orchestrator log. **D5 binds:**
    - the Mock applies `Q` to every received component (after the gain) and every transmitted component;
    - the ramp moves onto the grid, `s_re = k mod 65 536` as a wrapping i16 and `s_im = 512·c`;
    - Mock values and golden hashes change once.
  - **D9:** KL-16 gains no quantization line.
- In the work dir:
  - `fable-review.md`, Major 1 and its notes on S5.
  - `test-plan-s3.md` and `s3-plan-dispositions.md`, the shape that worked.
  - `sol-s3-dispositions.md`: S3 fixed RM-13's qualification "UHD Module until S5", and S5 removes it.
- In the tree:
  - `crates/ezsdr-mock-radio/src/{lib.rs (the ramp at ~:704), channel.rs (the clip at ~:127)}` and the rest of the Mock's receive and transmit paths.
  - The acceptance tests that hash or compare Mock values (`crates/ezsdr-acceptance/tests/*`, golden files, `oracle/mod.rs`).
  - The Python suite's Mock expectations (`python/tests`).
  - `design/09-mock-radio.md` (MR-13, MR-32, MR-35, MR-36), `design/07-radio-model.md` RM-13, and `KNOWN_LIMITATIONS.md` KL-16.

## Sequences the plan must cover (expected result; basis VERIFIED/INFERRED)
1. **Receive.** Every Mock receive value (ramp, channel model and noise, after the gain) is `D(Q(v))`, bit for bit. The ramp is `[D(k mod 65 536 as i16), D(512·c)]` and crosses 32 767 → −32 768 on the device lattice. Gaps, flags and ticks are unchanged.
2. **Transmit.** Every decoded transmit component is `Q(x)` before the channel or loopback sees it. Saturation replaces the clip, so −32768 is reachable. `tx_clipped` and `rx_clipped` count saturations; state the exact rule and its boundary on both sides.
3. **Parity with S3.** The same booked waveform gives the same codes on the Mock and on the UHD FakeDevice. A cross-Provider test pins this; name it and say which file can see both.
4. **No new refusal.** NaN and out-of-range components are refused as before (RM-13). An existing refusal is not turned into a saturation.
5. **Golden hashes and fixtures** that change: list each one, show that the change is exactly the quantization, and show how a reviewer can tell. The orchestrator wants one place that regenerates them, not hand edits.
6. **Spec text.** The following become false and must change, in DA-1 format with the rationale in the Changes table:
   - MR-13, MR-32, MR-35, MR-36;
   - RM-13, whose "UHD Module until S5" qualification goes;
   - any other `design/` or KNOWN_LIMITATIONS sentence.
   
   KL-16 gets no new line (D9). If an existing KL-16 sentence becomes false, say so.
7. **Hardware-rule audit** (AGENTS §9 step 1). List every test whose expectation computes Mock values from a rule, across crates and in Python, as a table: test, expectation, still right / fixed / cannot tell.
8. **Unchanged.** The UHD Module, the Kernel, other Providers, and the full suites.

## The plan must give
- **For each sequence:**
  - the test (file, name, new or changed);
  - what it asserts;
  - how it observes it;
  - the wrong implementation that fails it;
  - its timing dependence (no wall-clock oracle).
- **Mutation rows** (`N74S5-`; Rust token anchors, the smallest unique text; each names its killer) for:
  - Q on receive (after the gain, not before);
  - Q on transmit;
  - saturation, and the counter's boundary;
  - the ramp's real and imaginary codes.
- **Existing mutation rows** whose anchor text S5 changes: each must still match exactly once, or be retargeted.
- **The size estimate** and a split into sub-steps that each leave the tree green (target ≈ 1500 lines each).
- **Design choices you assume.** Mark each as yours, for the orchestrator to confirm.

Report in at most 40 lines when `test-plan-s5.md` is written.

---

<!-- brief-s5.md -->

## #74 S5 — the MockRadio models the sc16 wire — phase B: implementation (sub-steps S5a, S5b, S5c)

You are the implementer (AGENTS §9).

**Where.** The main tree `~/local_work/Ez-SDRv4`, branch `work/n74`, which holds S1 and S3. S3 is the UHD Module's flip to sc16. It is
committed, and waits for its bench smoke before it lands.

**Risk: risky.** S5 moves the boundary between the Mock and the hardware it stands for, and the test oracles across crates.

**Reviews and commits.** Self-review is waived for a Sonnet implementer. After you report each sub-step, fresh reviewers look at it, and the
orchestrator commits it. **Do not commit or push.**

## Read first, in the work dir `~/.cache/ezsdr-fixes/2026-12-04-n74/`
1. `test-plan-s5.md`, the plan you wrote.
2. `s5-plan-dispositions.md`. It **overrides the plan** where they differ. Sol's M1–M5 and minors become failing-first tests.
3. `design.md`, §4 (rows MR-13/32/35/36, RM-13, RM-2, KL-16) and the Orchestrator log. **D5 and D7 bind.**
4. `sol-s3-dispositions.md` and `review-s3b-dispositions.md`, for what S3 did on the UHD side. The UHD FakeDevice is S5c's other half.

## Rules
- Run `cargo fmt --all` before you report. Builds use the tree's own config, so the target stays outside the tree. Temp files go on /tmp.
  Kill processes by PID only.
- **No mutation tools.** That means no `mutate.py`, no `remote_mutate.py`, and no applying a mutant. You write the rows in
  `plan/maintenance/tools/mutations.json`, keeping its existing layout (append only, no reformatting), and the orchestrator runs them.
  `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 3f811470` must report 0.
- No version bumps and no `SCHEMA_CHANGELOG`. Never touch `v3/` or another worktree.
- **Python.** Use `~/.cache/ezsdr-venv/bin/python`, with `PYTHONDONTWRITEBYTECODE=1` and `EZSDR_SERVER` set to the `ezsdr-server` binary
  built from this tree. pytest may be missing, so run `python -m unittest discover -s tests` from `python/`.
- No wall-clock oracle in a new test.
- You may hand purely mechanical bulk edits to Go DeepSeek, following `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt`. Run it in the
  foreground and say in your report what you handed it.

## This run: sub-step <SUB>
<TASK>

## Report (≤ 40 lines)
- the files, with line counts;
- the tests you added or changed;
- the rows you added or retargeted;
- the results of every command you ran;
- every departure from the plan or the dispositions, and why;
- open points.
