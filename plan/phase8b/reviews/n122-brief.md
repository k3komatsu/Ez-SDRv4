# #122 — briefs (design, phase A, phase B S1, S2)

## brief-design.md

## #122 — step-0 design: a declared Spec run on hardware from Python

You draft a design (AGENTS.md §9 step 0) for GitHub issue #122, read only. Repository `~/local_work/Ez-SDRv4` (main a283d22f; the main tree is lane 1's, on `work/n129`: read it, never write it). Write only `~/.cache/ezsdr-fixes/2026-12-04-n122/design.md`. No builds needed; if you build, `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`.

### The need (issue #122)
Python reaches a declared ExperimentSpec only through `Session.run` (`run_child`, EA-14, `design/16-easy-api.md`). A child Run of a device-paced Session is refused (KC-37a, KG-12: the child would open the parent's device again), so on an X310 a Python user cannot run a Spec at all. A Spec built and checked against MockRadio cannot be run unchanged on hardware, although Spec Runs with exact schedules (compile before RUN) are what Vision §54's sweep and the Mock ↔ X310 parity aim at. Options named in the issue (not decided): (a) hand the parent's devices to the child (quiesce the parent's streams, give them back after; the design Phase 7 deferred: `plan/phase7/00-overview.md:68`, T14 at `:150`); (b) a standalone Spec Run entry in Python (`ezsdr.run(spec, profile)` or a server mode) that opens the device for that Run alone, with its own Manifest.

### Constraints and settled principles
- AGENTS.md §3 (Everything is a Run; compile before RUN; Kernel stays small — a Kernel change needs a strong case; intent vs binding).
- Owner 2026-11-20: unsynchronised USRPs are separate Runs in separate server processes; a synchronised bundle is one compound instance (memory, and `plan/phase8b/01-device-bundle.md` §12).
- Pre-release: breaking changes are allowed when better long-term (AGENTS §6); lean: prefer refusing/deleting over building frameworks; scope creep is a defect.
- The simulation child-Run behaviour (RS-25a; per-child Manifest, seed reproducibility) must not regress.
- Remote use goes through ssh carrying the server's stdio (handoff §3 row "リモートからの利用").

### The draft must give
1. The user-facing contract: what a Python user writes to run a Spec on an X310 (and on MockRadio, unchanged), what they get back (RunResult? Manifest path? captures via #73's `mem:`/files), what they cannot do, how errors and refusals appear.
2. At least two alternatives (including (a) and (b), and any better one you find — e.g. a top-level run that needs no Session at all), each with the reasons it is rejected or chosen, and what each costs in Kernel/Vocabulary/server/Python changes (file pointers).
3. The principles that decide the cases (device ownership across Runs, Manifest identity, lease/stop, child vs top-level Run, what happens to an open interactive Session).
4. A check against existing promises: EA-*, RS-*, KC-37a, KG-12, KL entries (`KNOWN_LIMITATIONS.md`) — list each one the choice changes.
5. Hardware/UHD evidence relied on (re-opening a device in one process, KEPT handles, the time setting at open — UR-7, UR-29), each VERIFIED (path:line or doc URL) or INFERRED.
6. What the choice makes impossible later, and the staging (sub-steps that leave the tree green).
7. The owner decisions it needs, one per line, each with the recommendation.

Keep it under ~350 lines. Report a 25-line summary when done.

## brief.md

## #122 — `ezsdr.run`: a declared Spec Run on hardware from Python — phase A: test plan only

Worktree `~/local_work/Ez-SDRv4-n122`, branch `work/n122` (from main a380f339; the orchestrator made it; its own `.cargo/config.toml` builds into
`~/.cache/cargo-target/Ez-SDRv4-n122`). **Phase A is read only**: write nothing in any tree; never touch `~/local_work/Ez-SDRv4` (lane 1),
`~/local_work/Ez-SDRv4-bench` or `v3/`. Work dir `~/.cache/ezsdr-fixes/2026-12-04-n122/`; write `test-plan.md` there. Builds in the worktree use
its config; temp files on /tmp; `PYTHONDONTWRITEBYTECODE=1`. Kill by PID only. Do not run mutation tools.

**Risk: risky** (AGENTS §9 step 1): a new server-level Run lifecycle, its departure path, and who releases the device. Steps 2–3 apply: you write the
test plan, Sol reviews it, then phase B implements in sub-steps S1 (server) and S2 (Python), each committed by the orchestrator on `work/n122`.

### Read first
- `design.md` in the work dir: §0–§2, §4, §8 and the **Orchestrator log** at its end. The log overrides the body where they differ (Fable's X1).
- `fable-review.md`: M1, M2, m2, m3, m4, m5, m6, n2, n3.
- GitHub #132 (`gh issue view 132`), folded into S1.
- `crates/ezsdr-server/src/{lib,protocol,transport,watch,main,catalogue}.rs`; `python/ezsdr/{_client,session,__init__}.py`; `design/16-easy-api.md`
  (EA-1, EA-4–EA-9, EA-13–EA-17c); the existing `ea_14_*`, `ea_15_*` server tests and `python/tests/` that drive `run_child` and interrupts.

### The decided design (owner D1–D8 and the orchestrator's adoptions; do not reopen — raise a concrete counterexample if you find one)
- **Python:** `ezsdr.run(spec, profile=None, inputs=(), duration=None, *, server=None, runs_dir=None) -> RunResult`. Argument errors (`ValueError`,
  `TypeError`) before the server is spawned, as `Session.run`'s. The result holds its **server connection**, not the device; `close()` is
  `Connection.close()` (closes the input, waits for the exit, kills after 30 s), never raises; `with` closes; a `weakref.finalize` closes a dropped
  result. `read(artifact) -> bytes`, `pieces(artifact)`, `capture(output)` (as `Session.run`'s `RunResult`, sharing its readers), `manifest`,
  `path`, `termination`, `entry` = `None`. A `refused` reply → `ServerError` (kind `refused`) after the server has exited; when its text is UHD's
  claim failure, one added line: "an earlier RunResult or Session of this process may still be open". **Every exception path** (refusal,
  `KeyboardInterrupt`, any other) waits for the server's exit before it raises.
- **Protocol:** a request `run { spec, profile?, inputs (sizes, body), duration_ns? }`, accepted only as the request after `hello`, instead of
  `connect`. Its reply is a **response of its own** (`spec_ran { manifest, path }` or a name you justify); `Ran.entry` stays mandatory (m6).
  After that reply only `read` is served; every other request is `protocol`; there is **no `finish` after it** (m4) — the end of input exits with
  status 0. Schemas regenerated (`schema_freeze` green); no version bump, no changelog entry.
- **Server:** `Server::run` shares `run_child`'s body split, its duration and `Stop {}` checks and its drive (helpers, not a copy). Both documents
  are parsed (`ExperimentSpec::from_json`, `BindingProfile::from_json`) and the duration/`Stop {}` rule checked **before** the device opens (M2).
  A refused `run` **exits the server** (`.exiting()`). Without `profile`, the default profile with every `feed` removed (`without_feeds`, EA-9).
  The handle stays local to the handler, never stored in `Server` (m5). The watch (EA-15) ends a Run whose input ends as
  `Stopped { client_disconnect }` and the Manifest is written. The top-level drive must not discard an error such as `NotOnPrimaryRoot` (m3).
  The Run's directory is `session-<pid>-<n>` (D6); captures are files read through `read` (D5, no capture memory).
- **The device is released before the reply is written** when the Run ended (M1): pinned by a FakeDevice test that observes the device's drop
  before the reply (a drop flag or the opener's `Arc` count), not by timing.
- **#132 (pre-existing, same file):** a refused `connect` also exits the server, and `connect`'s profile and `initial` are parsed/checked before
  `assemble` opens the device as far as they can be without the device (say what cannot, and why).
- **Spec text:** EA-1, EA-4, EA-5, EA-7e, EA-8, EA-9, EA-13, EA-14, EA-15, EA-16 (with n2: a `duration` end is `Stopped { client }`, only a
  scheduled `Stop {}` gives `Completed`; n3: one remote-use line on `ServerAliveInterval`). DA-1 format. KL-24, KL-1, KL-51, KL-43, §54, `sweep.py`
  and EA-19 are S3 (the orchestrator's texts, D7/D8); list them, do not draft them.

### Sequences the plan must cover (expected result; basis)
1. `hello → run` on the default (Mock) profile → own reply: `run.kind` `spec`, no parent, binding without feeds → `read` of the capture → input
   closed → exit 0. (VERIFIED: `start_spec_run`, `without_feeds`.)
2. The same Spec on the FakeDevice → `HardwareInLoop`, equal `spec.hash`, the capture at its requested index (as
   `uhd_59_receive_capture_starts_at_the_requested_index`); **the device dropped before the reply** (M1).
3. A device-paced Spec with a scheduled `Stop {}` and no `duration` on the FakeDevice → `Completed` at its Stop, not an instant
   `Stopped { client }` (m3; INFERRED risk).
4. Order: `connect → run`, `run → connect`, `run → run` (after a successful run), `submit`/`finish`/`advance` after the reply → each `protocol`.
5. Refusals before a Run exists: a Spec that does not parse, a profile that does not parse, no `duration` and no `Stop {}`, an oversize duration →
   `refused`, **the opener is never called**, the server exits.
6. An opener that fails ("Failed to claim device") → `refused` naming it, no Manifest, the server exits.
7. The input ends mid-run (`serve_watched`) → `Stopped { client_disconnect }` Manifest written, `EndOfInput`.
8. #132: `connect` with a bad `initial` / profile → `refused`, opener not called where checkable first; any refused `connect` exits.
9. Python (mocked connection): the request's shape; `duration_ns` rounded as `Session.run` rounds it; `close()` closes and waits; `refused` →
   `ServerError` with the process exited; the claim hint line; the finalizer closes a dropped result.
10. Python (real server, default profile): a Spec run and its capture; `with` closes; `KeyboardInterrupt` mid-run → the server has exited before the
    exception propagates and a `client_disconnect` Manifest is on disk under `runs_dir`.
11. Unchanged: every `ea_14_*` (including `ea_14_a_child_of_a_device_paced_session_opens_no_device`), `test_v54_a_sweep_of_child_runs`,
    `v58_09_*`; the server's existing mutation rows in `lib.rs` must still match exactly once after the helpers move (`rules.py`).

### The plan must give
- For each sequence: the test (file, name, new or changed), what it asserts (1–2 asserts), how it observes it (probe, call log, drop flag, process
  exit status — no wall-clock oracle, note 51 `mech:wall-clock-test-oracle`; a bounded wait writes `EZSDR-INFRA:` via the existing helper), the
  wrong implementation that fails it, and its timing dependence.
- Mutation rows (prefix `N122-`; Rust token anchors, Python exact substrings, smallest unique text; each names its killing test), one per decision:
  parse-before-open, refused-run-exits, the order flag, the drop before the reply, the drive's error not discarded, the Python wait-before-raise,
  the finalizer, #132's exit.
- Existing tests whose expectation changes (e.g. a test that retried `connect` after a refusal): audit table (test, expectation, still right / to fix
  / cannot tell).
- Where the code and the decided design disagree (something the design assumes that the code does not give), list it with path:line.
- Size estimate (production, tests) per sub-step.

Report in at most 40 lines when `test-plan.md` is written.

## brief-b.md

## #122 — phase B: implement S1 (server), then stop

Worktree `~/local_work/Ez-SDRv4-n122`, branch `work/n122`. You may now edit this worktree only (never `~/local_work/Ez-SDRv4`, the bench worktree or `v3/`). Do not commit or push; the orchestrator commits each sub-step. Build with the worktree's `.cargo/config.toml`; temp files on /tmp; `PYTHONDONTWRITEBYTECODE=1`; kill by PID only; never run `mutate.py` or apply a mutant (the orchestrator runs rows through `remote_mutate.py`). `cargo fmt --all` before reporting.

Implement **S1 only** (the server side: protocol, `Server::run`, the pre-open checks incl. #132, schemas regenerated, spec 16's EA rows for the server, the Rust tests R*) against `test-plan.md` as amended, plus `recheck-plan-dispositions.md` (write those tests first and see them fail where the plan says they should). Do not touch Python (S2) or the S3 records (KL, Vision, `sweep.py`, EA-19, handoff).

Self-review (AGENTS §9 step 5): one round, after the tests pass: `opencode2 run --standalone -m opencode-go/deepseek-v4.1-flash#max --agent plan --auto "<checklist>"` with this checklist on your S1 diff: every planned sequence has its test and the test observes what the plan says; each N122 row breaks its named test (by reading); scope against the plan (missing/extra); every "every/only/all" claim searched over its callers; every `design/` sentence the change makes false is amended; maintainability (AGENTS §9 five points). Fix or reject each finding with its reason.

Before reporting: `cargo test -p ezsdr-server`, `cargo test -p ezsdr-acceptance` (the uhd/ea tests), `cargo test -p ezsdr-kernel --test schema_freeze` (or the schema test the repo uses), `cargo clippy --workspace --all-targets -- -D warnings`, `python3 plan/maintenance/tools/rules.py --base a380f339`, and the Python suite unchanged (`EZSDR_SERVER=<this worktree's built ezsdr-server> ~/.cache/ezsdr-venv/bin/python -m pytest python/tests -q`).

Report (at most 40 lines): files changed, tests added (by plan id) with first-fail evidence, the rows added/re-anchored with their killers, the self-review findings and their disposition, every command's result, and anything in the plan you could not do and why.

## brief-s2.md

## #122 — phase B, S2: the Python side (`ezsdr.run`), then stop
S1 is committed on `work/n122` (05c96a54 + its review fix; 31/31 touched rows killed). Same rules as brief-b.md (worktree only, no commit, fmt,
`PYTHONDONTWRITEBYTECODE=1`, no mutation tools). Implement **S2 only**: `python/ezsdr` (`ezsdr.run`, the owning `RunResult` with `read`, `pieces`,
`capture`, `close`, `with`, `weakref.finalize`, the claim-refusal hint line, `Connection.close` waiting in a `finally` whatever `stdin.close()`
raises, every exception path waiting for the server's exit before it raises, the export) and EA-16's text (with n2/n3 and the codes sentence if
any; DA-1), with the Python tests P1–P13 of `test-plan.md` as amended and `recheck-plan-dispositions.md` (N2: P13(2) triggered by a refusal
reply; P12's Spec cannot end by itself). Share the artifact readers with `Session`'s `RunResult` rather than copying them. Do not touch the S3
records (KL, Vision §54, `sweep.py`, EA-19, handoff) and leave the server alone unless a Python test shows a server defect (then report it first).
Self-review: one round as in brief-b.md, on the S2 diff only (reviewer `anthropic/claude-haiku-5-5#high`).
Before reporting: the whole Python suite against this worktree's server binary (`EZSDR_SERVER=…`), run twice; `cargo test -p ezsdr-server` still
green; `rules.py --base a380f339`. Report the pre-existing failure `test_ea_16_ctrl_c_to_the_client_group_does_not_kill_the_server` separately
(does it fail in the full suite on both runs, on this binary and on a380f339's?).
Report in at most 30 lines: files, tests by plan id, rows added (prefix `N122-P`) with killers, self-review dispositions, command results.

