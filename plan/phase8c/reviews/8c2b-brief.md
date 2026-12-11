# 8c-2b — brief, launch 1: the test plan (2026-12-10)

Repository: the main tree `~/local_work/Ez-SDRv4`, branch `work/8c-2b` (local, never pushed), start commit `15171960` (8c-2a landed as `0399eef7`). Lane 2 is idle. Read AGENTS.md first (§2 spec format, §6, §7, §9), then handoff.md.

## What 8c-2b is
The UHD Provider side of the Replay radio: everything the Module does with the Replay calls 8c-2a gave the `Device` trait. Design (decided; read it whole): `plan/phase8c/01-replay.md` — the stage row §10.1 `8c-2b` (scope, the spec rows it touches, the KL entries), the sequences §10.2 (every row whose stage names 8c-2b, with its expectation), the decisions §4 (D1–D5, B1 the lease, RC1 the STOP confirmed by UNDERFLOW, B7 the issue hold, M1 the Stop bound, M3 the report queue), the evidence §7 (VERIFIED/INFERRED), §8, §12, and the orchestrator questions at the end (each says how it was decided). The one-line decisions: `plan/phase8c/01-replay-decisions.md`. What 8c-2a built and why: `plan/phase8c/reviews/8c2a-dispositions.md` (read the stage dispositions), `8c2a-design-note.md`, UR-2b/2c/3b/33b–e/34/35 in `design/18-uhd-radio.md`, `crates/ezsdr-radio-uhd/src/{device.rs,replay.rs,fake_replay.rs,uhd.rs}`. The Mock's side and the shared pure rules: 8c-1 (`plan/phase8c/reviews/8c1-dispositions.md`, `crates/ezsdr-radio/src/replay.rs`, MR-43, RM-40), KL-58.

Scope (§10.1 row): the arm path (graph changes before any C API streamer; a Replay radio opens no C API transmit streamer); the open STOP; the upload worker (cleanup, timeout, `record_restart`, writing the zero region); the issue hold (issue lead); the lease feeder (1 s × 2); the lateness verdict at issue; STOP, its confirmation by UNDERFLOW, the zero EOB play; reading the Replay report queue (UR-28, M3); the `BurstTracker` header; the Manifest rows; every ending (Stop, Stop between issue and `at`, late after issue, DRAM underflow, starvation, loss); the free order. Specs: the row's list in 18 and 02 (SC-29), KL-58 (8c-2b's part), KL-5, KL-13, KL-16, KL-41, KL-42, KL-49 — say which text each change makes true or false. KL text and any new refusal a user sees are decided by the owner: put the proposed wording in the plan as a question.

**Risky** (a queue, deadlines, a lifecycle, ownership across the FFI). Sequences: every §10.2 row naming 8c-2b (S1, S2, S3–S6, S7, S8, S9, S9b, S10, S10b, S11, S12, S13, S14, S15, S16, F1, F4, F5, F7, N1, N2, N3, N4, N5, N6), each with the expectation there.

Lessons this stage must carry (8c-2a's records):
- `planned-state-read-as-actual` is at its third strike in 8c: a verdict (late, confirmed, ended) is recorded at the instant it is observed, never stored ahead and read later as the present (spec 22 VH-2). For every state the Provider keeps (issued, confirmed, the lease depth, the valid stretch), name its owner and the event that sets it.
- `radio-rule-implemented-twice`: the Mock (8c-1) and the UHD Module must decide each Replay rule through the one function in `ezsdr_radio::replay` (earliest start, the Stop bound, the issue edge, tiling, the shares). List each rule the Provider needs and where it already lives; a second copy is a finding.
- `loss-checked-apart-from-call`: every Replay call checks the loss first (UR-3b); the Provider never calls C++ after a loss (it leaks the handle).
- The FakeDevice is now event-stepped; its INFERRED points (8c-2a dispositions; the 8c-3 bench list) must not become Provider expectations without being marked INFERRED.
- Failing-first is run, not reasoned: each new test is run against the tree before its code and the log kept.

## The test plan (write it to `test-plan.md`)
For each sequence: the test (name, crate, file, feature), what it asserts, how the assertion observes the behaviour (the FakeDevice's manual clock and records, the Manifest, events; no sleep, no wall clock), and the wrong implementation that would fail it. Also:
- the Provider's state for a Replay stream: each fact, its owner, the transitions, and the sequence that could make two representations disagree;
- the shared rules: each Replay rule the Provider uses and the `ezsdr_radio::replay` function it calls; any rule not there yet, and where it should go;
- every spec text the stage makes true or false and the `*Test:*` lines; the KL entries with proposed wording (owner's decision);
- the `#[ignore]` hardware tests (with the 8c-3 bench in mind) and their FakeDevice rehearsals: an audit table (test, expectation, its rule, the rehearsal);
- mutation rows you plan (id, file, the behaviour mutated, the killer); token anchors for Rust, exact substrings otherwise; rows needing `features: ["uhd"]` say so;
- sub-steps of about 1 500 lines of code and tests each, each leaving the tree green;
- open questions for the orchestrator (only what the design leaves open), each with your recommendation.

Rules: read-only except the plan file; builds only through `plan/maintenance/tools/remote/rdev.py` (this PC is the bench host and is shared; no local cargo load); never `mutate.py`, no mutant in the tree or a copy; no hardware; nothing under nohup or in the background at the end. Final message: the plan's path, its sub-steps, its open questions.
