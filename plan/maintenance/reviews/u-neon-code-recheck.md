# Step U — Step-End Code-Review Fix Re-Check

Model: Gemini (Neon, high effort)

## Checklist (1)–(8) & Mutation Kill Reasoning
1. **U-K3 on `ideal` + U-25:** OK. `Channel::ideal` sets `phase_behavior_on_retune = "deterministic"` (`channels.rs:878`), so `MockRadio` skips `lo_phase(&mut lo)` (`lib.rs:3316`), and U-K3 pins `seed 7 == seed 8` without a stage before comparing with `lab.phase_noise`. U-25 (`SimRng::new(0, "fixed")`) compiles and makes seed 7 and 8 identical, so `assert_ne!(a, other)` kills it.
2. **`Iq::unit` subnormal scaling + U-26:** OK. `2^64` is exact, lifts `2^-1074` to `2^-1010 >= MIN_POSITIVE` with zero rounding, leaves normal `n` bit-identical, and makes `(±5e-324, ±5e-324)` unit length to 1 ULP. U-26 (`if false && n.is_subnormal()`) compiles and returns `(1, 1)` (length √2), killed by `ch_13_iq_arithmetic_by_hand`.
3. **`test.sees` + U-29:** OK. `SeesInterleaving` perturbs only when `calls > 0` and another instance ran between its calls (isolated static, single test). U-29 (`while next_b < input.len()`) runs B to completion then C to completion, so `test.sees` returns `Ok(())` and `.expect_err` kills it (`test.shared` still fails before it).
4. **`stage::table` refusal + U-27, U-28:** OK (see Minors 1–2). One home (`stage.rs:195-208`) checked before duplicate id; reached as `EA-7: ...` in `assemble` and `<program>: EA-7: ...` in `--list-stages`; `escape_debug` safely neutralizes control chars and leaves normal ids untouched. U-27 (drops `hash.chars()`) is killed by `("test.a", "h\r")`; U-28 (drops `|| hash == "-"`) is killed by `("test.a", "-")`.
5. **`list_stage_table` + U-30..U-32, U-15, U-23:** Production code and unit tests are solid (`table.len() - stages.len()` exact; stderr text, empty stdout, `gain_table` shadow, control char, and `-`/user `"builtin"` listing all pinned). U-23 (`ExitCode::SUCCESS`), U-30 (`index >= builtin`), U-31 (`builtin = 0`), and U-32 (`writeln!(out, ...)`) compile and are killed by their named tests. **U-15 does not compile (Major 1).**
6. **Python `STAGE_HINT` + U-34 + EA-10d:** OK. Matching `"(see the server's --list-stages)"` matches CH-13's two refusals (`radios.rs:476,485`; `str::Debug` does not escape `'`). The new `unknown key --list-stages` case in `test_cancel.py:625-626` kills U-34. EA-10d text matches code.
7. **Memory polynomial delayed higher-order + U-33:** OK. `c[2][1] = [0.25, 0]` on `[2, 0, 0]` expects `y[1] = 2.0`; U-33 (`self.window[0]` magnitude `0`) yields `0.0`, killed by `lab_memory_polynomial_by_hand`.
8. **CH-13 / EA-7 / Changes text:** CH-13 deduplication and Changes rows are accurate (stale `register_with_stages` removed); EA-7 has an omission (Minor 1) and CH-13 a small escaping precision gap (Minor 2).

## Findings (Blocking 0 / Major 1 / Minor 2)

### Major 1 — Re-anchored row U-15 fails to compile (`E0507`)
- **Location:** `plan/maintenance/tools/mutations.json:58318-58319` (`crates/ezsdr-server/src/process.rs:53-55`)
- **Detail:** `list_stage_table` now iterates `table.iter().enumerate()`, so `implementation` is `&StageImpl`. U-15's `"new": "let _ = (implementation.id, hash);"` moves `implementation.id: String` out of a shared reference (`error[E0507]`), failing `remote_mutate.py` with `COMPILE ERROR` (mutation-row defect only; production code is clean).
- **Fix:** Change U-15's `new` to `"let _ = (&implementation.id, hash);"` (killed by `ea_07_list_stages_prints_the_table`).

### Minor 1 — EA-7 `assemble` wording, `*Test:*` list, and docstrings lag the new refusal/tests
- **Location:** `design/16-easy-api.md:48,52`, `crates/ezsdr-server/src/catalogue.rs:157-158`, `crates/ezsdr-server/src/process.rs:62`
- **Detail:** EA-7 paragraph 1 (`assemble`) and both docstrings still mention only repeated-id refusals (omitting control chars / hash `"-"`), and EA-7's `*Test:*` omits the three new `process.rs` unit tests that pin `--list-stages` stderr text, empty stdout, and control-char refusal.
- **Fix:** Align EA-7 paragraph 1 and the docstrings with CH-13's `stage::table` refusals, and list the three `process.rs` unit tests on EA-7's `*Test:*` line.

### Minor 2 — CH-13 says "with control characters escaped" while code uses `str::escape_debug`
- **Location:** `design/11-simulation-channel.md:132`, `crates/ezsdr-sim/src/stage.rs:201`
- **Detail:** `escape_debug` also escapes `'`, `"`, and `\`.
- **Fix:** Write `(<id> escaped with escape_debug)` in CH-13 (or keep if punctuation in ids is out of scope).

**Verdict: FAIL** (sole Major is the broken mutation row U-15; all production fixes and tests are sound.)

Skipped: read-only review—did not run `cargo test`, `pytest`, or `remote_mutate.py`; anchor uniqueness was verified with `anchor.py`, and compile/kill behavior was reasoned statically.
