# #129 — briefs (phase A test plan; phase B)

---- brief.md

# #129 — no device call after the loss is marked — phase A: test plan only

Main tree `~/local_work/Ez-SDRv4`, branch `work/n129` (from main a56c720a; the orchestrator made it). **Phase A is read only**: write nothing in any tree; never touch `~/local_work/Ez-SDRv4-n73` (lane 2) or `v3/`. Work dir ``; write `test-plan.md` there. Builds only with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`; temp files on /tmp; `PYTHONDONTWRITEBYTECODE=1`. Kill by PID only. Do not run mutation tools.

**Risk: risky** (AGENTS §9 step 1): it changes a lifecycle (what may reach a device after its loss). Steps 2–3 apply: you write the test plan, Sol reviews it, then phase B implements.

## The issue
GitHub #129 (`gh issue view 129`). uhd-control's poll checks `core.is_lost()` once (`crates/ezsdr-radio-uhd/src/provider/control.rs:295-301`), then `check_device` (`control.rs:693-731`) calls `ref_locked_of` and then `time_now_of` with no re-check. A loss another owner publishes between them is followed by a device call on a dead link, which can block for UHD's timeout. `t3_floor` (`provider/core.rs:~1304`) reads `time_now_of` the same way. UR-16 ("no new device call is initiated once their owners see the loss") and UR-29 read stronger than the code.

## The decided design (orchestrator; do not reopen — raise a concrete counterexample if you find one)
- **D1 — one refusal point, in `Bundle`** (`crates/ezsdr-radio-uhd/src/bundle.rs`). Every `Bundle` method that reaches a leaf checks the Bundle's mark first; once marked (by the first `lost: true` answer through `stamp`, or by `mark_lost`), it returns `Err(DeviceError { lost: true, .. })` **without calling the leaf**. `Bundle` stands in front of the FakeDevice and `UhdDevice` alike, so the rule is written once. Methods that must still work after a loss (`host()`, `mark_lost`, pure bookkeeping such as `stream_device`, whatever `close_streams`/drop do for a lost device today) are listed as exceptions, each with its reason.
- **D2 — the refusal names the original cause.** The Bundle keeps the first lost answer (device and message; `mark_lost` without an answer keeps none). A refused call returns that device and message, so whichever thread publishes first, `DEVICE_LOST`'s message and the `timing { device_lost }` row say what actually failed. Without a kept answer the message is `UR-29: the device was lost before the call` (device `None` unless the call names one — decide and say which).
- **D3 — `UhdDevice` hardening, leaf level.** Each `UhdDevice` call made under its `control` mutex checks `self.lost` after taking the mutex and returns the lost error without the FFI call, so a call queued behind one that was blocked on the dead link is not made either. The FakeDevice does not block, so this is pinned by a source scan in the style of `uhd.rs:2328` (every `lock(&self.control)` is followed by the check, or is on a listed exception), not by a run.
- **Not adopted:** admitting the poll's reads under `core`'s `device_gate` (`admitted`, `core.rs:1587`). The gate is held across the call, so a poll read blocked 1–3 s on a dying link would hold up every stream owner's loss publication and a Stop's `rx_stop_admitted` — a regression of the stop bound. Also not adopted: a re-check of `is_lost` in `check_device` alone (one origin of several; `t3_floor` and any later caller would need the same).
- **Not promised:** a leaf call already in flight when the mark is set runs to its end (or UHD's timeout). The spec says so.
- **Spec:** UR-16 and UR-29 (`design/18-uhd-radio.md:319`, `:475`) say precisely what holds: after the first lost answer or `mark_lost`, no call reaches a device through the Bundle, and a `UhdDevice` call waiting for its control mutex is not made; a call already in the leaf completes. DA-1 format (normative text and `*Test:*` lines; rationale goes in the Changes row). List every other `design/` sentence the change makes false.

## Sequences the plan must cover (each: expected result, basis VERIFIED/INFERRED)
1. Poll: `is_lost()` false → (seam after the check) another owner publishes the loss → the poll's `ref_locked_of` makes no leaf call, and `time_now_of` is not called; one `DEVICE_LOST`.
2. Poll: `ref_locked_of` returns `Ok` → (seam between the two reads) loss published → no `time_now_of` leaf call.
3. Unmonitored device (time read only) and N = 2 (loss on device 0 → device 1's turn makes no leaf call).
4. `t3_floor` after a loss: no leaf time read; the recovery ends as it does today (`t3_interrupted`).
5. Bundle marked by a lost answer on thread A before A publishes → thread B's call is refused → whichever publishes first, the event names A's device and message (D2).
6. A failed read that is not a loss leaves the Bundle unmarked; the next read is made (UR-29's 1 s rule unchanged; existing tests at `control.rs:2100-2411` stay green).
7. Audit: every `Bundle` method that reaches a leaf goes through the check — a source-level test in `bundle.rs` (like `uhd.rs:2328`) so a later method cannot bypass it; the exceptions are named in the test.
8. D3's source scan over `uhd.rs`.
9. Nothing before a loss changes: `arm`'s `ref_locked_of`, `prepare`, opens; the full existing suite.

The seams: `core.probe(name, None)` with `test_support::probe` (`provider/test_support.rs:519`); add probe names where the poll needs them (after its `is_lost` check, between its reads). The FakeDevice records its calls (see `marked_lost`, `device.rs:1504`, and the call logs the existing UR-29 tests read); observe "no leaf call" from that log, not from timing.

## The plan must give
- For each sequence: the test (file, name, new or changed), what it asserts (1–2 asserts), how it observes it, the wrong implementation that fails it, and its timing dependence (none: manual clocks, probes; no wall-clock oracle — note 51, `mech:wall-clock-test-oracle`).
- The mutation rows you will add (id prefix `N129-`; Rust token anchors, smallest unique text; each names its killing test), one per decision: the Bundle check, the kept answer, each exception that would be wrong if dropped, D3's check.
- The exception list for D1 and D3 with reasons, from reading every `Bundle` method and every `lock(&self.control)` in `uhd.rs` (table: method, reaches a leaf?, after-loss behaviour, reason).
- Existing tests whose expectation the change alters (any test that calls through a marked Bundle and expected the leaf to be called): audit table (test, expectation, still right / to fix / cannot tell).
- Size estimate (production, tests). Keep it small: this is a narrow fix.

Report in at most 40 lines when `test-plan.md` is written.

---- brief-b.md

# #129 — phase B: implement

Same step, same tree: main tree `~/local_work/Ez-SDRv4`, branch `work/n129` (orchestrator's). Implement `test-plan.md` (v2) **as changed by the re-check dispositions at the end of `plan-dispositions.md`** (decided; do not reopen). One sub-step.

Rules: edit only the files the plan names (crates/ezsdr-radio-uhd/src/{bundle.rs,device.rs,authority.rs,provider/**}, design/18-uhd-radio.md, plan/maintenance/tools/mutations.json; ask before anything else); never touch `~/local_work/Ez-SDRv4-n73` or `v3/`; never commit or push; kill by PID only; temp files on /tmp; failing-first where practical (record which new tests failed before the fix in `failfirst.txt`). Tests that can depend on timing: 20 runs. Run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base a56c720a`.

Mutation rows: run only the rows you add or whose anchor or killing test you change, **only** through `simq` and `remote_mutate.py` (AGENTS §7): `simq env REMOTE_SSH="ssh -o BatchMode=yes" REMOTE_CPUS=4 python3 plan/maintenance/tools/remote/remote_mutate.py plan/maintenance/tools/mutations.json sim02:8,sim03:8 ID1 ID2 …` (IDs space-separated; simq may wait for lane 2's gate). Never run `mutate.py` locally. For the masked-row audit (plan §4), run those rows the same way and fix the tests of any that survive.

Self-review is waived (orchestrator, Sonnet implementer). Report in at most 40 lines: what changed (files, lines), test and row results, the masked-row outcomes, spec text changed, deviations from the plan with reasons, and anything open.
