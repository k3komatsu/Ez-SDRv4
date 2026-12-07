# Brief: #139 — N = 2 Bundle: the transmit-report reader spins on tx_async when no transmit stream is open

Repository ~/local_work/Ez-SDRv4, branch work/n74 (the main tree; do not switch branches, do not commit, do not push). Read AGENTS.md first (§7, §9) and design/18-uhd-radio.md around line 112 (the `Bundle` rules) and UR-33 (line ~515-560, a call on a stream with no streamer).

## The defect (VERIFIED on the 2026-12-07 bench, X300 #2 + #1)
A Session on a two-device Bundle with no transmit stream open: `ezsdr.radio.uhd.stats.tx_errors` = 19 787 in 2 s and a `rejected` row `tx_async: UR-2: tx stream 0 is not open on any device`. The same connect at N = 1: 0. Cause (read by the orchestrator): `Bundle::tx_async` (crates/ezsdr-radio-uhd/src/bundle.rs:451) uses `stream_leaf`, which refuses a stream no leaf opened when there is more than one leaf (`leaf_of`, bundle.rs:293). At N = 1 `leaf_of` falls back to leaf 0, whose `tx_async` answers `Ok(None)` for a stream without a streamer (UhdDevice, src/uhd.rs:1153-1154; the FakeDevice answers the same after waiting its timeout on the host clock, design/18 line ~526). The Provider's readers (provider/tx.rs `reports`, ~line 1369; provider/core.rs ~1401) treat `Ok(None)` as "no report" and an `Err` as a counted error.

## Decision (orchestrator, recorded here)
A `Bundle` of more than one leaf answers `tx_async` on a stream no leaf opened by passing the call to leaf 0, which has no streamer for that stream (no leaf has it) and so answers as UR-33 says of a stream without a streamer: no report (`Ok(None)`), the FakeDevice after its wait. Every other call on a stream no leaf opened stays refused as now (UR-5h line 112; `rx_packet_samples` 0, closes no-ops). Rejected: (a) making the Provider's readers skip unopened streams — the reader then needs a second notion of "open" next to the device's, and N = 1 already relies on the device's answer; (b) answering `Ok(None)` at once in the Bundle — on the manual clock a reader looping on an immediate `None` cannot advance the clock (the reason the FakeDevice waits, UR-33).

## Work
1. Failing first: a FakeDevice test at N = 2 (a Bundle of two fakes, as the existing Bundle/Session tests at N = 2 build it; find them with `grep -rn "Bundle::new" crates/ezsdr-radio-uhd/tests crates/ezsdr-radio-uhd/src`) whose Session/Run has no transmit stream open: `tx_errors` absent or 0 and no `rejected` row for `tx_async`. Show it fails before the fix (paste the failure in your report).
2. A unit test in bundle.rs's test module: at N = 2, `tx_async` on a stream no leaf opened returns `Ok(None)` and reaches leaf 0 (the recording leaf there shows the call), while `tx_send` on the same stream is still refused with the UR-2 text.
3. The fix in `Bundle::tx_async`, smallest form.
4. design/18-uhd-radio.md line 112: state the `tx_async` exception in the same sentence as the other answers (`rx_packet_samples` answers 0, `tx_async` is passed to device 0, which answers as UR-33 says of a stream without a streamer, …); add the new tests' names to that rule's `*Test:*` line; add one row to the spec's closing Changes table (date 2026-12-07, "#139: …"). design/18 is in the strict format (AGENTS §2): normative text only in the rule, no issue numbers or history there; the Changes row carries the reason. `python3 plan/maintenance/tools/rules.py --base HEAD` must pass.
5. A mutation row in plan/maintenance/tools/mutations.json (find the list the bundle.rs rows live in) that restores the refusal for tx_async (Rust token anchor, smallest unique text); it must be killed by your tests. Check its anchor matches exactly once (`python3 plan/maintenance/tools/anchor.py` or rules.py, see AGENTS §7). Do NOT run mutate.py; do not apply a mutant to the tree. The orchestrator runs remote_mutate.py.
6. Search every other reader that may call a stream call on a stream no leaf opened at N > 1 (`rx_recv`, `rx_stop`, `tx_send`, ...): list each caller with path:line and say whether it can reach an unopened stream on a two-device Bundle. Change nothing there; report it.

## Rules
- cargo build/test/clippy through `python3 plan/maintenance/tools/remote/rdev.py -- <command>` (or locally with TMPDIR=/tmp); run `cargo fmt --all` before reporting; `cargo clippy -p ezsdr-radio-uhd --tests -- -D warnings` and the same with `--features uhd` via rdev; `cargo test -p ezsdr-radio-uhd` must pass.
- No version bumps, no SCHEMA_CHANGELOG. Build output never in the tree. Kill processes by PID only.
- Do not touch crates/ezsdr-radio-uhd/tests/common/sc16.rs, tests/hardware.rs or tests/fake.rs's n74 tests (another change, already made by the orchestrator, is uncommitted in the tree: leave it as it is).
- Self-review is waived for this step (small, not risky); the orchestrator reviews and an independent reviewer follows.

## Report
What you changed (files, one line each), the failing-first output, test results (counts), clippy, rules.py, the mutation row (id, list, anchor), item 6's caller table, and anything you could not do.
