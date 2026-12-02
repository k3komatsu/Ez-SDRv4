# 8b-3 — briefs (step brief, then the sub-step briefs 3a–3d)

---- brief.md

# 8b-3 — one PPS edge sets every device's time (§3.7, F3) — phase A: test plan only

Worktree `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3` (base main `61fb96c6`). **Phase A is read only**: write nothing in the worktree. Never touch `~/local_work/Ez-SDRv4` (the main tree) or `~/local_work/Ez-SDRv4-bench`. Work dir `<work dir>/`. If you build to check a fact: `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`, temp files on /tmp.

**Risk: risky** (a lifecycle — the Authority's construction and the time every Run's root counts from; the boundary between the FakeDevice and the hardware; a refusal users see). AGENTS §9 steps 2–3: phase A writes the test plan; Sol reviews it; phase B implements.

**Landing constraint**: 8b-3 lands **after the day-2 bench's records are placed** (`place_measurement.py` `DEFINES`, `plan/phase8/tools/place_measurement.py:30`, needs `tests/hardware.rs` and `tests/common/measurement*` unchanged between the bench commit `ba1af1d7` and placement). Develop on `work/8b3`; nothing here blocks day 2.

## Read first
- Design (decided by the owner, 2026-11-20): `plan/phase8b/01-device-bundle.md` §3.1, §3.2, **§3.7** (the procedure, F3), §3.9 item 4, §3.10, §8 (the table and §8.2), §9, §10, §13 (this is 8b-3). Fable's review `plan/phase8b/reviews/01-device-bundle-fable.md` M4.
- 8b-2 as landed (`a122b753`): `plan/phase8b/reviews/8b2-{brief,decisions,dispositions,test-plan}.md`; `crates/ezsdr-radio-uhd/src/bundle.rs` (the `solo` methods, `ref_locked_of`), `src/authority.rs:337-370` (`epoch`, `DeviceAuthority::new`), `src/uhd.rs:860-905`, FakeDevice's PPS (`src/device.rs` `set_time_zero` ~1546, `time_last_pps` ~1617, `set_time_next_pps` ~1627, `latched_at`/`fold_at` ~1266–1292, construction ~1063), `provider/mod.rs:282-346` (`one_device`, the `device` row's `time_check: null`).
- **The hardware evidence**: `bench/2026-11-30-8b0/README.md` and `results/sync_check.jsonl` (S3, S4b, S4c); the procedure that produced it, `plan/phase8/tools/sync_check/sync_check.c:84-147` (`bracket_ok`, `set_time`).
- Spec: `design/18-uhd-radio.md` UR-2, UR-6, UR-7, UR-30, UR-33; the *Changes* table. Format rules: AGENTS §2 (rule format; `rules.py`).

## Scope of 8b-3
1. **The Authority over the `Bundle`'s devices** (§3.7 order): `DeviceAuthority::new` takes the per-device `clock_source` / `time_source` lists (and `args`) and sets each device's sources **in list order, device 0 first** (UHD's `set_clock_source` itself waits up to 30 s for the lock, `x300_mb_controller.cpp:236-255`; the Module adds no wait). A lock failure on any device keeps the `REFERENCE_DID_NOT_LOCK` prefix so the server's reopen still fires (UR-7), and names the device. `Bundle` gains the per-device methods the procedure needs (`*_of(i)`, like `ref_locked_of`); the trait leaks no index (§3.1).
2. **The time-setting procedure** (§3.7, F3), one path for every N, used whenever `time_source` is not `internal` (N = 1 included; `set_time_unknown_pps` is no longer called). `time_source` `internal` stays `set_time_now(0)` at N = 1. Up to 3 attempts, then the Session is refused (`UR-7: the devices did not take one PPS edge after 3 attempts: <reason>`; the reason names the device and the failed condition, as S4b's `no PPS edge on h1`).
3. **The FakeDevice faults** (§3.7 "fake の要件"): "this device's arm applies one second late" and "no PPS reaches this device", plus the minimal way for **two FakeDevices to share one manual clock** (today each builds its own, `device.rs:1068`). Only what 8b-3's tests need: the full two-fake Provider rig is 8b-4's.
4. **Manifest**: the `device` row's `time_check` (null since 8b-2c) is filled from the procedure (the shape is the owner's: propose one, below). The clock's `set_by` (`ezsdr.radio.uhd.set_time_unknown_pps:<args>`) becomes untrue: propose the new text (owner). `epoch()` is shared with UR-6's prepare check (`provider/mod.rs:285`): keep the two in agreement.
5. **Leftovers** (AGENTS §9 maintainability 4): the `set_time_zero(true)` path, the `uhd_usrp_set_time_unknown_pps` FFI declaration and its users, and what the ~25 forwarding test doubles forward — remove what 8b-3 makes unused, or say why it stays.
6. **A hardware test of the Module's procedure** (§8.1: 11-27/11-30 ran `sync_check`, "Module の道は未試験"): an `#[ignore]` test that builds a `Bundle` of two `UhdDevice`s directly (not through `from_binding`, which refuses N ≥ 2 until 8b-4) from two env args and runs `DeviceAuthority::new` with daisy-chain sources, printing a line with the time check and a `VERDICT`; and the N = 1 external-PPS case. Each with its FakeDevice rehearsal in the default suite booking the same boundaries (AGENTS §9 "Hardware tests and bench values"). They run at a later bench (after day 2).

**Not in 8b-3** (8b-4): `from_binding` opening N ≥ 2, the source rules (D-4: a follower that is not `external` refused), duplicate serials, the two-fake Provider rig, the KL texts. **Item 6** (the increment check at connect) is not in scope; the owner decides it separately.

## The procedure: where the hardware evidence differs from §3.7's text — the plan must settle each
The passing hardware runs (S3 10/10, S4c 10/10; S4b refused 10/10) used `sync_check.c`'s `set_time`, which differs from §3.7 in ways that matter:
- **Value**: it arms a nonce (`max(time_now) / mcr + 1000` s, `sync_check.c:86-89`) so that reading it back proves the arm took; S3's `last_pps` reads exactly the set value (`200400000000` = 1002 s) on both devices. §3.7 arms 0 and accepts "`a` is 0 or a multiple of `mcr`". With 0, a device whose arm did nothing can pass when its own count happens to be near 0 or a whole second (a FakeDevice built at a whole second of its manual clock is exactly that). **Recommended lean option**: before the arm, `set_time_now` every device to a far value (e.g. 1000 s, at once, no PPS), so that only the arm can bring the count into `[0, 1.1 s)`; the root still counts from 0 at the edge (TM-3, UR-7). Propose this or a better one, with the failure it prevents as a test.
- **The latch after the set edge**: the increments right after a passing check were not exact in 4 of 20 runs (S4c run 2: h0 +16, h1 +20; h0 is off by non-multiples of 20). So a re-read after a crossed bracket reads the *next* latch and can fail "multiple of `mcr`" or `L[h] == a` on a healthy pair. **Recommended**: the check reads only the set edge's latch — `a == b == the set value` exactly (20/20 on hardware), `L[h] == a`, `time_now(h)` inside the handle-0 bracket within 10 ms; a crossed bracket (`a ≠ b`) or a bracket wider than 10 ms is re-read up to 3 times, and a re-read that finds a later latch voids the attempt (re-arm) rather than judging it. Say whether a void attempt counts toward the 3.
- **Followers' edges**: `sync_check` waits for each follower's own latch to change (`wait_change`, 1.2 s) before reading, and 10 ms after; a follower with no PPS is then "no PPS edge on h<i>" (S4b). §3.7 waits only on handle 0. Adopt `sync_check`'s order or justify not.
- **Arming straddling an edge**: `sync_check` re-reads handle 0's latch after the arms and voids the attempt if an edge passed (`sync_check.c:121`). Include it.
- **N = 1 with `clock_source internal`, `time_source external`**: the master clock is not locked to the PPS reference; the check must still pass on a healthy device (the set edge's latch is exact; only later latches drift).
- **Edge waits** sleep on the host clock (~1 ms steps, up to 1.1 s), never busy-poll (the manual clock advances only when every participant is idle, `host.rs` M2/M5).
- **Time**: worst case before a refusal ≈ 3 × (1.1 + 1.1 + 1.2 s); say what the connect costs when healthy (today `set_time_unknown_pps` takes up to 2 s, UR-7's text).

## Sequences the plan must cover (expected results; add any your reading finds)
- N = 1, `time_source internal` → `set_time_now(0)`, no PPS calls, epoch `Arbitrary` (unchanged).
- N = 1, both sources external, healthy → time set at one edge, first attempt; epoch `Pps`; `time_check` filled; root reads ticks from 0 at the edge.
- N = 1, clock internal, time external → passes; epoch `Arbitrary`.
- N = 1, no PPS → 3 attempts, refused with the reason; the Authority is not built; the server's Connect refusal carries the text (not the reopen path: no `REFERENCE_DID_NOT_LOCK`).
- N = 2 (Bundle of two fakes on one manual clock), healthy → passes, both devices read the same latch.
- N = 2, device 1's arm one second late → `L[1] ≠ a` → retried; with the fault on every attempt → refused naming device 1.
- N = 2, device 1's arm late on the first attempt only → passes on attempt 2 (the record says attempts = 2).
- N = 2, no PPS on device 1 → refused, "no PPS edge" naming device 1 (S4b's analogue).
- An arm that does nothing (mutation of the fake's / Bundle's routing) → refused, not passed.
- An edge passes while the arms are issued → that attempt void, next attempt passes.
- A crossed verification bracket → re-read; a re-read finding a later latch → void, re-arm (per the rule you settle).
- Device 1's lock fails at `set_sources` → refused with `REFERENCE_DID_NOT_LOCK` naming device 1; device 0's sources were set first (order).
- Sources are set in list order, device 0 first, before any time call (call-order assertion over both fakes' call logs).
- A loss (`lost: true`) during the procedure → refused, every leaf marked (UR-29, the `Bundle`'s stamping).
- UR-6: the Provider's `prepare` check still accepts its own Authority's root and refuses another (the `epoch`/`set_by` change on both sides).
- The day-2-independent hardware tests and their rehearsals (scope 6): each rehearsal books the same boundary on both sides.

## Deliverable
`<work dir>/test-plan.md`:
- A proposed split into sub-steps that each leave the tree green (for instance: 8b-3a the `Bundle` per-device methods, the fakes' shared clock and faults, no visible change; 8b-3b the procedure in the Authority, the refusal, `time_check`, `set_by`, spec text; 8b-3c the hardware tests and rehearsals, leftovers).
- Per sub-step: each sequence's test (new / changed), rig, assertion, how it observes the behaviour, the wrong behaviour that fails it, timing dependence (manual clock everywhere possible; no wall-clock oracle), mutation rows planned (Rust token anchors, smallest unique text, killing test named).
- The rule you settle for each point of "where the hardware evidence differs", with the evidence (`path:line`, the jsonl rows) and VERIFIED / INFERRED for each UHD fact (UHD v4.10.0.0 source: `gh api repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0 -H 'Accept: application/vnd.github.raw'`).
- Every spec sentence to change (design/18 UR-2, UR-6, UR-7, UR-30, UR-33, U5 if touched, the *Changes* row; anything else the change makes false) with draft text in rule format.
- **For the owner** (flag each; one recommendation each, with the rejected alternative): the `time_check` row's shape (per device: what it holds — e.g. `{ method, attempts, set_value, last_pps, time_delta_ticks }`, and what it is when `time_source` is internal); the new `set_by` text; the refusal reason texts (exact strings); UR-7's "up to 2 s" replacement.
- The audit table (AGENTS §9 step 1): every hardware test and rehearsal whose expectation comes from UR-7 (grep `set_time_zero`, `set_time_unknown_pps`, `time_last_pps`, `DeviceAuthority::new`, `Pps {`, `hw_b2`, `pps.rs`) — test, expectation, still right / to fix / cannot tell.
- The `DeviceAuthority::new` callers (fake.rs ×10, authority.rs ×8, tests/common ×2, hardware.rs ×2, parity.rs, server catalogue.rs, provider/mod.rs) and how each changes.

Report (Japanese, short): the plan's path, the sub-step split, the rules settled for the four differences, sequences added, the owner items with your recommendation, open questions.

---- brief-3a.md

# 8b-3a — the `Bundle`'s per-device methods, two fakes on one manual clock, the fake's PPS faults (no user-visible change)

Worktree `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3` (base main `61fb96c6`). You may now edit files **in this worktree only**. Do not commit, stash, push, reset or switch branch (the orchestrator commits each sub-step). Never touch `~/local_work/Ez-SDRv4` (the main tree) or `~/local_work/Ez-SDRv4-bench`. Work dir `<work dir>/`. The worktree builds into `~/.cache/cargo-target/Ez-SDRv4-8b3` (its `.cargo/config.toml`).

**Implementer mode**: you write production, tests, spec text and mutation rows yourself (DeepSeek only for bulk mechanical edits if you judge it pays, per the handoff §5 rules). Self-review waived; the orchestrator's sub-step review (Opus + Terra) follows.

## Binding inputs
`test-plan.md` v3 (sub-step **3a only**), `plan-dispositions.md`, `plan-dispositions-2.md`, in the work dir. **Orchestrator decision on your open point**: the setter replacement `set_time_zero(bool)` → `set_time_now(ticks)` is **the first change of 3c**, together with the procedure — not in 3a, and no temporary `set_time_unknown_pps` trait method. So 3a does not touch the `set_time_zero` signature, `hardware.rs` or `tests/common/measurement*` (DEFINES paths) unless the plan's 3a items require it — if one does, say which and why in the report.

## Scope (3a, from the plan)
`Bundle::{len, set_sources_of, time_now_of, time_last_pps_of, set_time_next_pps_of}` through one routing helper shared with the solo trait calls (stamping, a loss marks every leaf); `FakeDevice::on_clock(config, host)` (two fakes, one manual clock; `new` delegates); `FakeFault::{ArmLate(n), NoPps, PpsOffset(..)}` and the in-crate knobs the plan names (`slow_next_arm`, `poll_budget`, …) with exactly the semantics v3 fixes (signed offset, no underflow); the plan's 3a tests (A-series) and mutation rows (Rust token anchors, smallest unique text, killer named; retarget N8B2A-22 here if `ArmLate` changes its anchored expression); UR-2 and UR-33 text in rule format with real test names. Nothing in production calls the new methods yet.

## Checks before reporting
`cargo fmt --all`; `cargo clippy --workspace --all-targets -- -D warnings`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -- -D warnings`; `cargo test --workspace`; new timing-dependent tests 20 times; `python3 plan/maintenance/tools/rules.py --base 61fb96c6`; every new or touched row via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <lists> sim02:4,sim03:4 <ids>` in the foreground, waiting for it. All rows killed. Failing-first: for each new test the plan says fails on the old code, the key failing line.

## Rules
Mutation rows only via `remote_mutate.py` (never `mutate.py` locally, never a mutant in a tree). Build output never in the tree. Temp files on /tmp. Kill by PID only, never `pkill -f`. chmod 644 new files. Do not touch `plan/maintenance/failure-mechanisms.md`, `KNOWN_LIMITATIONS.md` or `handoff.md`. Keep the host's load low (it is shared).

Report (Japanese, short): diff stat (prod / test / spec / rows separately); tests added with their failing-first lines; rows and outcomes; spec rules changed; deviations from the plan; open questions.

---- brief-3b.md

# 8b-3b — the Authority over the device list: sources in list order (time still set as today)

Worktree `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3` (3a committed locally as `dcc25815`). Edit this worktree only; do not commit, stash, push, reset or switch branch. Never touch the main tree or `~/local_work/Ez-SDRv4-bench`. Work dir `<work dir>/`.

**Implementer mode**: as 3a (you write everything; self-review waived; Opus + Terra review follows).

## Binding inputs
`test-plan.md` v3 (sub-step **3b only**: the B-series tests, §9.2 the `DeviceAuthority::new` caller table, its rows and spec text), `plan-dispositions.md`, `plan-dispositions-2.md`, `dispositions-3a.md` (the "For 3c" notes are not for 3b).

## Scope (3b, from the plan)
`DeviceAuthority::new(device, clocks, devices: &[OneDevice])` and `epoch(&[OneDevice])` (N = 1 values unchanged); sources set over the list **in list order, device 0 first**, through the `_of` methods; the length check; every caller in §9.2 (including `hardware.rs` and `parity.rs`, the server's `catalogue.rs`, `provider/mod.rs`'s UR-6 check); `OneDevice::{new, internal}` if the plan needs them. The time is still set through the trait's `set_time_zero(time_source != "internal")` (3c replaces it); a `Bundle` of two is refused there by the solo routing, as on main.

**The lock-failure text** (owner item O3, not yet decided): implement the plan's proposal — `REFERENCE_DID_NOT_LOCK` at byte 0, today's text byte for byte up to `(`, the device inside the parentheses `(device <i>: <UHD's text>)`; any other source error `UR-7: device <i>: <message>`. Keep the exact strings in one place each so a different owner answer is a one-line change; list them in the report. The existing pins (`protocol.rs:1719`, `fake.rs:4891`, KL-1's quoted text) must stay true.

## Checks before reporting
`cargo fmt --all`; clippy (workspace + `rdev.py -- cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -- -D warnings`); `cargo test --workspace`; the Python suite only if a refusal text a Python test reads changes (`PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` from this tree's build); new timing-dependent tests 20 times; `rules.py --base 61fb96c6`; new and touched rows via simq + `remote_mutate.py` in the foreground, all killed; failing-first key lines where the plan says a test fails on the old code.

Rules as in brief-3a.md (rows only via `remote_mutate.py`; no build output in the tree; /tmp; kill by PID only; chmod 644; do not touch failure-mechanisms.md, KNOWN_LIMITATIONS.md, handoff.md; low host load).

Report (Japanese, short): diff stat (prod / test / spec / rows); the exact refusal strings; callers changed; failing-first lines; rows and outcomes; deviations; open questions.

---- brief-3c.md

# 8b-3c — the time-setting procedure (one PPS edge, far preset, up to 3 attempts), the refusal, `set_by`, `time_check`

Worktree `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3` (3a `dcc25815`, 3b `911b0a3e`, local commits). Edit this worktree only; do not commit, stash, push, reset or switch branch. Never touch the main tree or `~/local_work/Ez-SDRv4-bench`. Work dir `<work dir>/`.

**Implementer mode**: as 3a/3b (you write everything; self-review waived; Opus + Terra review follows). This is the step's core: take the time to make each test observe what the plan says.

## Binding inputs
`test-plan.md` v3 (sub-step **3c**: the setter replacement, `set_time.rs`, the V/R/C series, rows, spec UR-6, UR-7, UR-7a…e, UR-30, §6 rows, EA-10/EA-16), `plan-dispositions.md`, `plan-dispositions-2.md` (the far preset rule binds), `dispositions-3a.md` (its "For 3c" notes and the re-check note: the fake's `set_time_zero(true)` branch goes with the setter), `dispositions-3b.md`.

## Scope
1. **First change**: the leaf trait's `set_time_zero(at_next_pps: bool)` → `set_time_now(ticks)` on every implementor and forwarding double; the `true` branch, the fake's unknown-PPS wait and the `uhd_usrp_set_time_unknown_pps` declaration and users go (or say why one stays). This touches `tests/hardware.rs` and `tests/common/measurement/multichannel.rs` (DEFINES paths; fine on this branch).
2. The procedure in `src/set_time.rs` exactly as v3 settles it (preset `F`, `p0 ≥ F`, arm 0, straddle check first, the `(lo, hi]` window, `BOUND` one named constant, void accounting, the reasons as a list, the diagnostic that never overwrites a more specific reason, the "For 3c" stale-latch wording); the pure `judge`; the Authority uses it whenever the list has more than one device or the device's `time_source` is not `internal`; `epoch` for N ≥ 2 and the new `set_by`; `time_check` recorded in the `Bundle` and rendered into the `device` row by the path v3 found (`render_time_check` from `from_binding`'s end and from the server right after the Authority) — including a Run refused before `prepare`.
3. Tests: V-series (pure), R-series (rig, every one with its `poll_budget` where v3 says), C-series (Authority/Provider/Manifest/server, the reopen with external PPS, the failed-prepare and Validate-refusal Manifests), A9–A11 moved from 3a; mutation rows (killer named; retire what the setter removes, e.g. N8B3C-20 per the plan, and retarget rows the setter change breaks).

## Owner items — not yet decided: implement the recommendation, one place each
O1 `time_check`: `{ "method": "next_pps", "attempts", "retried": [reasons], "time_delta_ticks" }` per device (v3 dropped `set_value`/`last_pps`), `null` when the time was set at once. O2 `set_by`: `ezsdr.radio.uhd.set_time_next_pps:<args>` (`;`-joined for N ≥ 2). O3 the procedure refusal `UR-7: the devices did not take one PPS edge after 3 attempts: <reason>` and v3's reason list. O4 the healthy-cost sentence as v3 words it. `BOUND` = 10 ms. Each is a single constant or format string so a different answer is a one-line change; list every user-visible string in the report.

## Checks before reporting
`cargo fmt --all`; clippy (workspace + `rdev.py -- cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -- -D warnings`); `cargo test --workspace`; the Python suite (refusal and Manifest texts change: `PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` from this tree's build); new timing-dependent tests 20 times; `rules.py --base 61fb96c6`; **the full mutation lists** (`REMOTE_SSH="ssh -o BatchMode=yes" REMOTE_CPUS=2 PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py all sim02:16,sim03:16`, foreground, ~25 min) since the setter change touches many rows' sources: every row killed except the known survivor phase7/G09. Failing-first key lines where the plan names them.

Rules as in brief-3a.md (rows only via `remote_mutate.py`; no build output in the tree; /tmp; kill by PID only; chmod 644; do not touch failure-mechanisms.md, KNOWN_LIMITATIONS.md, handoff.md; low host load). The context is long: if you compact, re-read this brief and the plan's 3c section before continuing.

Report (Japanese, short): diff stat (prod / test / spec / rows); every user-visible string; tests added with failing-first lines; full-list mutation result; deviations from v3; open questions.

---- brief-3d.md

# 8b-3d — the Module's hardware tests of the procedure and their FakeDevice rehearsals; remaining leftovers

Worktree `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3` (3a `dcc25815`, 3b `911b0a3e`, 3c `49841c45`, local commits). Edit this worktree only; no commit/stash/push/reset/switch. Never touch the main tree or `~/local_work/Ez-SDRv4-bench`. Work dir `<work dir>/`.

**Implementer mode**: as before (you write everything; self-review waived; review follows).

## Binding inputs
`test-plan.md` v3 sub-step **3d** (D1, D2, D3 and their rehearsals; §9.1 audit; the plan's 3d leftovers that 3c did not already take), `plan-dispositions*.md`, `dispositions-3c.md` (the setter and `set_time_unknown_pps` are already gone).

## Scope
1. `#[ignore = "needs a USRP: see plan/phase7/bench.md"]` tests in `crates/ezsdr-radio-uhd/tests/hardware.rs` (thin entries; logic in a new `tests/common/<name>.rs` like `s4bench.rs`): D1 — a `Bundle` of two `UhdDevice`s from `EZSDR_UHD_ARGS` and `EZSDR_UHD_ARGS1` (daisy chain: device 0 `internal`/`internal`, device 1 `external`/`external`; or both `external` for a distributor, chosen by an env value), `DeviceAuthority::new` directly (not `from_binding`, which refuses N ≥ 2 until 8b-4), print one line with the `time_check`, the set edge's age bounds (dispositions-2: from instants the test records), each device's `time_now` comparison after `new`, and a `VERDICT d1 PASS|FAIL|INCONCLUSIVE …`; D2 — N = 1 with `clock_source internal`, `time_source external` (and both external), the same line shape, with finite informational edge reads; D3 as the plan says. No transmit anywhere (assert it: no TX stream is opened). Print enough for `bench/<session>/results` rows (the bench-records rule: rows are made from summary/VERDICT lines, never typed by hand).
2. Each with its FakeDevice rehearsal in the default suite that runs the same helper on fakes and books the same boundaries on both sides (AGENTS §9 "Hardware tests and bench values"): healthy PASS, the age bound just inside/outside, a follower with no PPS → the procedure's refusal reaches the VERDICT as FAIL with its reason, a device-call error → INCONCLUSIVE.
3. The §9.1 audit table from the plan, updated to the code as it now stands (every hardware test and rehearsal whose expectation comes from UR-7: still right / fixed / cannot tell), written to the work dir as `audit-3d.md`.
4. A bench snippet for a later session (not day 2): the `hw` command lines for D1 (daisy chain and distributor) and D2, written to the work dir as `bench-snippet-3d.md` — **do not edit `plan/phase8/bench.md`** (the orchestrator places it). Include the negative control the owner runs by hand (follower PPS cable out → D1 FAIL with "no PPS edge" / "time_now differs").
5. Mutation rows for the verdict boundaries and the no-transmit assertion (killer named).
6. Spec: UR-34's hardware test list and any rule that names these tests.

## Checks before reporting
`cargo fmt --all`; clippy (workspace + `rdev.py -- cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -- -D warnings`, which compiles `hardware.rs`); `cargo test --workspace`; `rdev.py -- cargo test -p ezsdr-radio-uhd --features uhd --test hardware -- --list` shows the new tests; new timing-dependent tests 20 times; `rules.py --base 61fb96c6 --renames <work dir>/renames-3c.txt`; new rows via simq + `remote_mutate.py` in the foreground, all killed.

Rules as before (rows only via `remote_mutate.py`; no build output in the tree; /tmp; kill by PID only; chmod 644; do not touch failure-mechanisms.md, KNOWN_LIMITATIONS.md, handoff.md, plan/phase8/bench.md; low host load).

Report (Japanese, short): diff stat; the tests and their printed line formats; rehearsals and their boundaries; rows; the audit summary; deviations; open questions.
