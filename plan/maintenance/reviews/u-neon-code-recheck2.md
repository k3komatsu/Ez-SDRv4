# Step U — Narrow Fix Re-Check

Model: Gemini (Neon, high effort)

1. **Major 1 (`U-15`, `plan/maintenance/tools/mutations.json:58319`):** Fixed. `"new"` is now `"let _ = (&implementation.id, hash);"` (anchor matches `crates/ezsdr-server/src/process.rs:55` uniquely); borrowing `&implementation.id` avoids `E0507` on `&StageImpl`, `ezsdr-server` does not deny `unused_variables` on `out`, and `ea_07_list_stages_prints_the_table` (`crates/ezsdr-server/tests/protocol.rs:1595`) asserts `stdout == "gain_table\t-\tstage\n"`, killing the mutant.
2. **Minor 1 (`EA-7` & docstrings):** Fixed. `design/16-easy-api.md:46`, `crates/ezsdr-server/src/catalogue.rs:157-158`, and `crates/ezsdr-server/src/process.rs:62` now match `ezsdr_sim::stage::table`'s three refusals (control char, hash `"-"`, repeated id) and exact `EA-7: <its refusal>` / `<program>: EA-7: <its refusal>` format; EA-7's `*Test:*` (`design/16-easy-api.md:50`) lists all three `process.rs` unit tests verbatim.
3. **Minor 2 (`CH-13`, `design/11-simulation-channel.md:132`):** Fixed. Now says ``(`<id>` as `str::escape_debug` writes it)``, matching `crates/ezsdr-sim/src/stage.rs:201`.
4. **Scope (`review/fix-delta.txt`):** Only these five hunks changed; no production code was altered.

**Verdict: PASS**

Skipped: read-only review on a non-git copy—did not run `cargo test` or `remote_mutate.py`; U-15 JSON validity and unique anchor match were checked by script, and compile/kill behavior was verified statically.
