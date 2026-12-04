# #122 — dispositions of every finding (decided by the orchestrator unless marked owner)

## plan-dispositions.md

## #122 — dispositions of Sol's test-plan review (sol-plan.md), decided by the orchestrator, 2026-12-04
All findings adopted. Amend test-plan.md accordingly:
- M1 R5b: the fit refusal is tested on a 1 GHz Simulation Authority (a profile that reaches it); the "one open, released before the refusal" property, if still needed, on a separate UHD binding with that Authority. Do not raise the FakeDevice's master clock.
- M2 R8b/#132: check before the open everything the pure layout answers (stream and channel counts that `initial::expand` uses, selector keys the Provider would refuse); only device-dependent checks (front-end identity, reference lock, claim) remain after the open. R8b pins zero opens for a layout-answerable `initial` error and for a selector typo. Name the function that computes the capabilities from the layout without a device; do not duplicate it.
- M3 R10: declare two distinct, unequal-sized inputs in the Spec and assert both verified hashes. R2b: clear the initial capture's output params as `ezsdr-acceptance/tests/uhd.rs:241` does, or select the scheduled capture by id.
- M4: add a configured-default-profile test (distinctive, with feeds → removed) and an explicit `profile=` override with the same config; add a horizon test: a scheduled Stop between 100 and 500 ms with `duration` 100 ms → the duration wins (catches ns-as-ticks).
- M5 R4: `hello → connect → run` with mismatched sizes → non-terminal `protocol`, the Session id unchanged, `status`, `finish`; and the same mismatch on an idle connection → `Exit::Replied`. Sizes are checked after the mode.
- M6 R7b/R7c/P12: synchronise at an in-drive gate (a probe or hook inside the drive), not at metadata appearing; assert `manifest["termination"]["reason"]`; P12's watchdog writes `EZSDR-INFRA:` before any faulthandler exit (or drop faulthandler).
- M7 P4–P6: inject an `OSError` (not BrokenPipe) from `stdin.close()` after a request error → the child is reaped and the original exception propagates. Fix `Connection.close()` so `wait()` runs whatever close raises (this is in scope: every exception path waits).
- Minors: R2a requires a clean `SpecRan` and a recorded writer observation; R13 made deterministic (a directory at `manifest.json`) and kept; P3 adds `inputs=[({}, "abc")]`; P7 calls `pieces()` and checks it; EA-16 wording: a `duration` that is reached ends `Stopped { client }`, and only a scheduled `Stop {}` (or, in simulation, running out of wakeups) completes.
- Rows: N122-02/R5a — pre-open cases use an opener that counts and refuses any open, valid durations in the parse cases; N122-05a retargeted at a top-level owner held through the reply (not the catalogue's bundle); N122-05b's killer is the fixed R5b; N122-06b reported as unreachable with its reason (R11 covers the decision only). Existing rows: C89-2-12/-18 stay on Session `finish`; add a row for the top-level finish/removal order if the new path has one; keep N73S3-12 on the child's store argument.
- C5/C6: load and parse a configured default profile before creating the directory; the built-in profile needs the directory for its Sink path — define "no directory for a pre-open refusal" in terms of the checks that precede it, and update `assert_no_run` callers whose refusals now leave `dir == None`. C2: add `hello → read → run` (idle `not_found`, then the run starts). C9: frame-decode errors keep EA-5 recovery; the terminal-refusal rule begins after decoding.
- After the amendment: N122-05a's gap accepted (decided by the orchestrator) — the catalogue-bundle retention mutant stays, labelled as proving retention, not reply order; reply order rests on R2a's in-writer observation.

## recheck-plan-dispositions.md

## #122 — dispositions of the plan re-check (recheck-plan-opus.md, recheck-plan-terra.md), decided by the orchestrator, 2026-12-04
The plan's one re-check is spent; these go into the implementation as failing-first tests, checked at the S1/S2 sub-step reviews.
- Opus N1 (R5b boundary hangs): the boundary Spec carries a scheduled `Stop {}`; assert `Completed`.
- Opus N2 (P13(2) passes on unfixed code): trigger with a refusal reply (stdin stays open), so `stdin.close()` raising is reached.
- Terra M3 (R10): the two inputs get distinct ids.
- Terra M6 (departure not held in the drive): R7b/R7c use a test-only gate that blocks inside the drive until the test has ended the input (no production env hook; a `#[cfg(test)]`/test-support seam as the crate already uses, or the probe mechanism). P12 (a real process) keeps its metadata gate, with a Spec that cannot complete by itself during the test (a streaming receive on a long virtual duration) and asserts `client_disconnect` only; say in the test why it cannot end by itself.
- Opus m1: R14's `sim.seed` in the environment section, not the selector. m2: N122-P1 re-anchored on the real handler plus a row for the cleanup-error suppression. m3: N122-18's replacement `Some(ns as i64)`. m4: N122-08/N122-16 name two distinct checks or merge.
- Terra minor: the R10 risk note updated.

## review-s1-dispositions.md

## #122 S1 sub-step review — dispositions (review-s1-opus.md, review-s1-terra.md), decided by the orchestrator, 2026-12-04
Rows: mutate-s1.log 33/33 killed (incl. N122-08).
Adopted:
- EA-5: say only `connect` and `run` refusals end the server; a `run_child` refusal does not (Opus 1, Terra minor).
- `run_child` must not change: the child path keeps its `ran` reply with `entry` and `path` whatever the drive returns (as before S1); only the top-level `run` surfaces a non-`Ended` drive error. EA-14a/EA-14 text follows (Opus 2).
- Comments and EA-10c say exactly what is checked before the device opens (counts and selector keys) and before the directory is made; where a check can move before `session_dir()` without the directory (selector keys, layout), move it, otherwise reword (Opus 3).
- DA-1: EA-10c and EA-14a become one topic each in a few lines with their *Test:* lines; mechanism detail out (Terra minor).
- Malformed-Spec cases run on an explicit FakeDevice profile with the counting opener, so zero opens is shown for them (Terra minor).
- Rows: drop N122-17 (same mutant as V08); N122-20 retargeted to the `tests/watch.rs` test that kills it by a plain assertion, `"kill": "bound"` removed; N122-04a `old` shortened to `self.ran = true;` (if unique); N122-10 models moving `read` back behind the live-Session check (Opus 5, Terra minor).
Rejected (with reason):
- Terra Major 1 and 3 (EOF between the drive's return and `finish`, a finish/removal ordering test): the drive returns only when the Run reached its horizon or ended, so a `Stopped { client }` written then is the duration's correct termination (EA-16, n2), not a lost departure; the window is the same as a child's today. Opus checked there is no separate top-level finish/removal step (`lib.rs:444-446`, `:377-378`). No test or row added.
- Terra Major 2's polling objection: R7b's Run is device-paced on the FakeDevice and R7c's simulated Run has a 10^6 s virtual horizon with a streaming receive; neither can end by itself before the test ends the input, so a registered signal (`watch.len() == 1`) is the in-drive gate. Its row point is adopted above.
Owner question pending: an explicit `profile=` with a `feed` (SB-22g) — refused before the open, or a Failed Manifest after one open (Opus 4).
- Fix round committed; N122-20 dropped by the orchestrator (identical mutant to C89-2-07).
- Owner (2026-12-04): an explicit `profile=` with a `feed` (SB-22g) is refused before the device opens (`ServerError` kind `refused`, no Run, the server exits), as D4's "no Run can exist" cases; children keep SB-22g at validate.

## review-s2-dispositions.md

## #122 S2 sub-step review — dispositions (review-s2-opus.md, review-s2-terra.md), decided by the orchestrator, 2026-12-04
Rows: mutate-s2.log 11/11 killed.
Adopted:
- Terra Major 2: every argument error, including the request's JSON encoding (a non-serialisable value, NaN with `allow_nan=False` as the client already encodes), is raised before the server is spawned: build the encoded request first. Add the cases to P3.
- Opus 4: one shared request builder for `Session.run` and `ezsdr.run` (P2 then pins the shared rounding once).
- Terra minor: P7 checks the pieces' sample values.
- EA-16 text: a drive error of a top-level run raises `ServerError` with the Manifest on the server's host (Opus 1, matching EA-14a); the `Session.run` row lists the child result's `read`, `pieces`, `close`/`with` and says the child's `close()` does nothing (owner, 2026-12-04); the *Test:* line names P2, P8–P11; interrupted-run captures are under the profile's Sink `dir` and the Manifest under `runs_dir` (Terra minor); the child result's `read`/`pieces` read any artifact the Session serves — say "through its Session" (Terra minor).
- Notes: the shared readers' docstrings name both owners; `fn run`'s doc comment mentions the pre-open SB-22g check and that its message mirrors the Kernel's (`validation.rs:230`).
Rejected (with reason):
- Terra Major 1 (a second Ctrl-C during the cleanup wait escapes before the exit): a second interrupt is the user insisting on leaving; the server's input is already closed, so it ends by itself (EA-15) or by its fail-stop backstop (KL-43); `Session.close` behaves the same today. Not promised; no change.

## code-dispositions.md

## #122 — dispositions of Sol's code review (sol-code.md), decided by the orchestrator, 2026-12-04
Full mutation lists before the review: 4294/4295, the survivor phase7/G09 is a known survivor.
Adopted:
- M1 (input ended during the open, Run still started): after the device opens and before the Kernel starts the Run (`start_spec_run`, and `connect`'s Session start), check whether the server's input has already ended (the watch's sticky state); if so, start nothing, release the device and exit as at the end of input (no Run, nothing written). The residual window (an end of input during prepare/arm/start themselves) stays and is named in EA-15's text. Test: the blocked opener → input closed → opener returns → zero `rx_start`/stream starts on the FakeDevice, exit at end of input; one row.
- M2 (a lost device is kept, so "released before the reply" is false after a loss): qualify EA-16 (and the Python docstring): the device is released before the reply unless it was lost during the Run — UR-29 keeps a lost device until its process exits, so close the result (which ends its server) to free it. No code change. Add a FakeDevice test only if the kept-handle count is observable cheaply; otherwise the text cites UR-29.
- M3 (binding-only refusals after the open): every check of the UHD Provider's binding that needs no device (`block_len`, the other `from_binding`/`layout` value checks) and the resolution of every binding's Module (an unknown Module anywhere) run before any device opens, for `run` and `connect`. Tests: `block_len = 0` and an unknown Module bound after the radio → `refused`, zero opens; rows.
- M4 (Python interrupt windows): create the connection inside the protected region (no statement between the spawn returning and the `try`), and `RunResult.close()` does not consume its finalizer until its wait has finished (an interrupted first `close()` leaves a second `close()` able to wait or kill). Tests: the two mock sequences Sol reproduced; rows. The residual window inside `Connection.__init__` after `Popen` returns is named in a comment.
- Minors: EA-10a says layout-answerable initial-stream refusals come before the open; EA-19 and §54 consistent (§54's snippet stays the Session form; EA-19 says `sweep.py` uses `ezsdr.run`, the form §54's new sentence names); the shared reader's message says `read()`.
Notes: not adopted as work (interrupted reads, child close then Session use: covered by existing semantics; hardware reopen while a result is open is S4's bench row).

### Re-check of the fix (recheck-code-opus.md, recheck-code-terra.md), decided by the orchestrator, 2026-12-04
Rows: mutate-fix.log 40/40 killed.
- Opus new Major (the "already ended" state read after the slow work): read `ended_before` first thing in `run` and `connect`, before copying/hashing inputs, reading the profile or making the directory. Test if a deterministic seam exists (a hook before the read); rows 24/25 stay.
- Terra M4 / new Major (the assignment window after `Connection(...)` returns; the acquisition test does not exercise it): the window is bytecode-level and cannot be closed without masking signals; accepted as residual, named in the comment at the call. The test is renamed and its comment says what it checks (the constructor's own cleanup when `hello` is interrupted); no row claims the window.
- Minors adopted: `assemble` drops its `record_rows_per_kind` check that `check_binding` already makes, and the UHD device list/layout is parsed once per request; EA-10c and EA-14a list what is refused before the open as the changelog row says; the comment at `_client.py:76` corrected; EA-15's residual-window sentence qualified (an end during prepare, arm or start ends a Run that started as `client_disconnect`; a stage that fails first ends as that stage's failure).
- Last narrow re-check (recheck2-terra.md, Terra): no Major; touched rows 11/11 killed (mutate-fix2.log). Minors: EA-10c's serial wording fixed by the orchestrator (multi-device identities are found before any open, UR-5); the binding still parses once for the pre-open counts and again in assembly — accepted (microseconds, one shared function, no duplicated decision); N8B2B-14/N8B4E-11 keep their kill, the ordering intent now rests on the pre-open tests (R8b, the run table) — accepted. Minor-only: no further re-check.

- Gate 1 (2026-12-04) FAIL, fixed by the orchestrator: `v58_10_experiments_name_no_mock_type` (sweep.py's new docstring named MockRadio; reworded) and N106-33 (a compile error: its anchor moved into `parse_binding`, where no device exists; retargeted to the `parse_binding` call in `from_binding`, killed by `ur_05_from_binding_refusals`, 1/1). The rest of gate 1 passed (4302/4304 rows, G09 a known survivor).
