# Phase 10 stage E — reviews and dispositions (orchestrator, 2026-12-06 to 12-08)

The stage: waveforms a component generates (`submit_generated`, the 1 GiB in-flight bound, `policies.generated_waveforms` with `count`, `hash` and `keep`, the Session's keeper that writes kept waveforms as `generated-<m>.cf32`, `BurstRecord.waveform_len`/`waveform_hash`), KL-57. Design: [../01-design.md](../01-design.md); Fable's design review [e-fable-design.md](e-fable-design.md); brief [e-brief.md](e-brief.md); test plan rev 3 [e-test-plan.md](e-test-plan.md); Sol's reviews [e-sol-plan-review.md](e-sol-plan-review.md), [e-sol-code-review.md](e-sol-code-review.md).

## Counts

| Round | Reviewer | Verdict | Major | Minor |
|---|---|---|---|---|
| design | Fable 5.2 | Kernel leg sound; Q5/D6 (write-at-end keep) needs rework | 7 (2 blocking + 5 major) | 9 |
| test plan rev 1 | Sol 6.2 | Not stated (7 majors; implicitly not ready) | 7 | 4 (grouped bullets) |
| test plan rev 1 | Gemini 4 Neon | FAIL | 7 | 3 (grouped bullets) |
| test plan rev 2 re-check | Opus | NOT READY (S1, S2 can start) | 1 | 8 |
| test plan rev 2 re-check | Gemini 4 Neon | NOT READY | 5 | 7 |
| S1 | Opus | FAIL | 1 | 8 |
| S1 | Gemini 4 Neon | FAIL | 3 | 5 |
| S1 fix | Gemini 4 Neon | PASS | 0 | 2 |
| S2 | Opus | PASS | 0 | 7 |
| S2 | Gemini 4 Neon | FAIL | 2 | 8 |
| S2 fix | Gemini 4 Neon | PASS | 0 | 4 |
| S3a | Opus | FAIL | 3 | 8 |
| S3a | Gemini 4 Neon | FAIL | 6 | 7 |
| S3a fix 1 | Opus | PASS | 0 | 6 (m1-m6) |
| S3a fix 1 | Gemini 4 Neon | FAIL | 3 | 6 |
| S3a fix 2 | Gemini 4 Neon | PASS | 0 | 2 |
| S3b | Opus | FAIL | 1 | 8 |
| S3b | Gemini 4 Neon | FAIL | 4 | 8 |
| S3b fix 1 | Opus | PASS | 0 | 5 |
| S3b fix 1 | Gemini 4 Neon | PASS | 0 | 3 |
| S3b fix 2 | Gemini 4 Neon | PASS | 0 | 4 |
| stage code review | Sol 6.2 | FAIL | 3 | 3 |
| stage code review | Gemini 4 Neon | PASS | 0 | 7 |
| code fix 1 re-check | Opus | PASS (1 minor will fail mutation gate: PE-81) | 0 | 9 |
| code fix 1 re-check | Gemini 4 Neon | FAIL | 2 | 6 |
| code fix 2 | Gemini 4 Neon | FAIL | 1 | 3 |
| code fix 3 | Gemini 4 Neon | PASS | 0 | 1 |


Mechanisms: no finding of the stage was given a mechanism of `plan/maintenance/failure-mechanisms.md` (decided by the orchestrator). The majors were defects of the new keeper (its waits, its file names, its bound across Runs, what an end request releases), each fixed with the test that pins it, none a repeat of a recorded mechanism. Issues #137 and #138 (filed in the design) carry no `mech:` label yet. Owner decisions are recorded in [../01-design.md](../01-design.md) and KL-57.


---

## Phase 10 E — test plan rev 1: dispositions (orchestrator, 2026-12-08)

Reviews: Sol 6.2 (`sol-plan-review.md`, FAIL, 7 majors, 4 minor groups), Gemini 4 Neon (`neon-plan-review.md`, FAIL, 7 majors, 3 minor groups). They overlap heavily; every finding is adopted unless rejected below. Owner questions: OQ1 (§1.3) and OQ2 (§1.4), both decided 2026-12-08.

- **OQ1 (owner, 2026-12-08): recommendation accepted** — an end request releases the stepped wait; see owner-decisions.md. Test: a stepped Run with a keeper that never answers, a client stop while a submission waits → the Run ends, Manifest returned, the waveform in `not_kept`, step 5 `timed_out` recorded; through the real Simulation driver.
- **OQ2 (owner, 2026-12-08): recommendation accepted** — `m` advances per attempt, names unique and never overwriting, holes allowed; EA-8 amended. Test (sequence 18): a pre-existing `generated-<m>.part` → that attempt fails and the foreign file is preserved; a second child Run on the same server keeps its waveform under the next number.

## Design changes (decided by the orchestrator; not user-visible)

- **D-a (Sol M1): charge the writer at the offer, not at acceptance.** The keep record's acceptance decision stays at admission (`entries`, `accepted_bytes`, `outstanding`; the kept set is unchanged), but `unwritten` counts only bytes **offered** and not yet answered. A stepped submission waits until `unwritten == 0 || unwritten + size ≤ GENERATED_KEEP_UNWRITTEN_BYTES` (or the record is closed / an end request is pending, OQ1), then adds `size` and offers, under the record's mutex. Bytes accepted but not yet offered are never charged, so the writer always holds every charged byte and the wait cannot deadlock with any number of waiting callers; the `size > KEEP_UNWRITTEN_BYTES` stop stays (a waveform that could never be offered). Device-paced: `unwritten + size > limit` → stop, as designed (offered at once, so accepted = offered there). Offer order across concurrent callers is not promised (file names are not ordered, OQ2). Test: Sol M1's two-caller case (A(3) held, B(2) and C(2) waiting at limit 3; release A → exactly one of B, C offered; release it → the other; both listed).
- **D-b (Neon M7b): the server never joins its keeper.** `Server::finish`/`drop` drops the channel sender and does not join `ezsdr-keeper` (a wedged write must not wedge the server's exit); the thread exits when the channel closes and its last write returns. Test: a keeper hook blocked in a write, then `finish()` returns within 1 s.
- **D-c (Neon M1, Sol minor 1): `submit_generated` with any non-`TxBurst` Action is refused `ezsdr.input` at KC-24 step 7**, `Abort` included (it must not reach the early Abort path). Sequence 7 adds `Abort` with bytes: `Err(ezsdr.input)`, the Run stays `Running`.

## Test plan (adopted; for rev 2)

- **Accounting boundary (Sol M3, Neon minors):** sequence 2 adds an input burst (PE-19) and a held pop (the counter falls at `recv`, before booking) observed with the budget full; sequence 5 adds a second Provider queue (the counter is Run-wide); sequence 3 freezes with one item popped and one queued, freezes again, exact counter (and drop "a following submission is admitted", unreachable after freeze); sequence 9 asserts `not_kept == admitted` (PE-24); sequences 1 and 13 use a two-channel fixture and assert length = samples per channel; sequence 1 asserts exact admissions and records, an empty `kept` under `count`/`hash`, and the queue at and before receipt.
- **Wait guarantees (Sol M4, Neon minor):** sequence 16 observes a genuinely pending submission (the `on_generated_wait` hook plus a check that the caller has not returned), runs an admission and a keeper answer from other threads before releasing it, records the keep mutex and slot guards, compares real Mock records, and asserts `A.written` precedes `offer(B)`; sequence 17 (FakeDevice) requires a booking or send acknowledgment before the writer is released, including for a burst accepted for keeping, so PE-58 (`!device_paced` removed) is killed.
- **Publication and cleanup (Sol M5, Neon M4, M7a):** sequence 21 drives a real Policy abort, opens the gate only from a hook inside step 5's wait, and adds `rs_44d_kept_lists_only_complete_files` to §4 (PE-63); sequence 20 covers both sides of the cut: an answer after RS-8a's timeout but before assembly is listed; after assembly `written` returns `false`, the shipped keeper removes the file (the test waits for the keeper's removal, PE-72), and the abandoned step-5 thread exits (observed); sequence 19 repeats a failed/unfinished hash (`bursts = 2`) and a successful hash after keeping stopped, so `not_kept` is exact under dedup.
- **Server (Sol M6, Neon M2, M3):** sequence 25 uses two successive `keep` child Runs on one server: distinct names and bytes, the first child's URI readable after the second; the Kernel `connect_session_spec` case stays; the device-paced child is refused by KC-37a (no `Failed{plan}` assertion). Sequence 18: a pre-existing `.part` is preserved, numbering after a failure is tested with a second child Run (a failure stops keeping in its own Run); reopened file bytes and SHA-256 match the BurstRecord and the ArtifactRef; the unlisted-file check covers generated output only. Numbering per OQ2.
- **Mutation rows (Neon M5, Sol minors):** every row whose mutant can hang (PE-54, PE-58, PE-67, PE-69) gets a test with a bound below the runner's timeout and `"kill": "bound"`, or a non-hanging killer (PE-69 through step 5's `timed_out` with one waveform under the cap); PE-21 is dropped (a compile error; the schema and round-trip assertions stay); PE-13b mutates the path its killer calls; PE-52 gets an exact-fit case with an earlier file unwritten; PE-61b gets a row or its citation goes; PE-34 one file per row; PE-67's test asserts no lock is held inside `offer`; keeper-only rows move to S3.
- **Sub-steps (Sol M7, Neon minors):** the `GeneratedLimits` override lands in S1; PE-22's killer and the `hash` Session propagation test in S1 (extended to keeping in S3); N125-2, N125-3 and N47S5-110 retargeted in S1, N110-4 checked in S3; MR-32's source amendment in S1; S1 spec edits cite no RS-44d before S3; `ezsdr-server/test-support` enabled for the acceptance tests that use keeper hooks (or those tests live in `crates/ezsdr-server/tests/`); fetch and diff regenerated schemas before the next `rdev.py` call overwrites the remote copy; the §2/§5 table mismatches fixed (PE-01..04 entry, PE-24 in S1, PE-42, PE-02..04 and PE-77/78 placement, `rs_44c_admitted_minus_not_kept_counts_the_bursts_of_kept_waveforms` and `rs_44b_the_kernel_constants_are_the_decided_values` in §3/§4).
- **Specs and hardware (Sol minors, Neon minors):** RS-45's canonicalisation and goldens; MA-14a's keeper-wait clause in S3; KC-24a reconciled with the real slot guards and D-a; UR-22's resumed part takes provenance from the same waveform; SC-29a says four fields today; NX-5 mentions `out`; `hw_b8_stop_end` added to the §6 audit with its FakeDevice rehearsal and verdict boundary tests, H5 row export named; one admitted non-finite waveform the Provider refuses, kept and counted under `keep`.
- **§1 questions:** §1.1, .2, .5, .6, .8 decided as the plan recommends (the 10⁴ case stays in a named gate if it leaves the default suite); §1.7 settled by KC-37a; §1.3 → OQ1, §1.4 → OQ2.

## Rejected

None.

---

## Phase 10 E — test plan rev 2 re-check: dispositions (orchestrator, 2026-12-08)

Re-checks: Opus high (`opus-recheck.md`, NOT READY, 1 major, 8 minors), Gemini 4 Neon (`neon-recheck.md`, NOT READY, 5 majors, 7 minors). This was the one allowed re-check (AGENTS §9 step 3): rev 3 applies the dispositions below **without another re-check**; what remains goes to failing-first tests and the first sub-step review (S1/S2 are not touched by any finding; S3 carries them). Every finding is adopted; none rejected. All decided by the orchestrator (internal; the owner's OQ1 case is unchanged: a wedged writer and a client stop still end the Run with a Manifest and step 5's `timed_out`).

## Design (amends design.md §12)
- **R-1 (Opus M1, Neon M2): accept, offer and release are three states.** Admission returns an internal pending keep (no `KeptWaveform` yet; `outstanding` and `unwritten` untouched in a stepped Run). At the offer, under the record's mutex: `unwritten += size; outstanding += 1`, and the `KeptWaveform` is built. A submission released by an end request without offering cancels the pending keep: it is **not** a failure (keeping does not stop, `first_failure` unchanged, no `KeptWaveform` dropped, no `unwritten` change) and adds 1 to `released`. The assembly's count line reports `outstanding + released` ("<k> kept waveforms were not written when the Manifest was assembled"); RS-8a's `timed_out` appears only when step 5 waited on a writer that was late (`outstanding > 0` at its deadline). `not_kept` stays `admitted − Σ bursts of entries with a file`.
- **R-2 (Opus minor 1, Neon M4): device-paced charges at admission.** In a device-paced Run acceptance does `unwritten += size; outstanding += 1` in the same locked section as the stop check and builds the hand-over; the offer follows at once with no wait. PE-58 is redesigned so its mutant makes a burst really wait (or is replaced by a row the F test kills), one crate/test filter.
- **R-3 (Neon M1, Opus minor 3): every end path wakes the waits.** The keep record carries its own `ending` flag, set under the keep mutex and followed by `notify_all`, from one helper called by every path that sets `shared.end` (`ending::first_end` and `ending::request`, and any other the implementer finds by grep). No lock-order change: the helper takes only the keep mutex, after `shared.end`'s work or with it released as the code requires; the plan states the order.
- **R-4 (Neon M3, Opus minor 8): the wait loop.** `loop { if ending || closed || fits { break } ; hook(guard held) ; guard = condvar.wait(guard) }`; the `on_generated_wait` hook runs holding the keep guard right before `wait` (it asserts no coordinator lock: `lock_record::held()` and admission not held); the waker takes the keep mutex before `notify_all`, so a wake cannot fall between the hook and the park. That the mutex is free while parked is shown by another thread completing `written(A)` while the waiter is parked.
- **R-5 (Opus minor 4): wording.** A Policy reaction runs on the control thread after the round, so it cannot release a wait parked on that thread; KL-57, RS-44d and sequence 21 promise release only for an end request that can arrive while a submission waits (a client stop or disconnect; an end from another thread). Told to the owner.

## Test plan (rev 3)
- Sequence 29: (a) after release then A answered → no `timed_out`, count line `1`, keeping not stopped, `unwritten == 0`, failure reason text exact; (b) wedged writer → `timed_out` and count line `2`; (c) a real first-end Policy reaction from another thread / the `first_end` path releases a waiter parked on a helper; (d) an end request made before the submission starts waiting (Abort then a generated burst in one turn) returns at once; (e) two waiters released by one end (`notify_all`). Rows for "release counts as failed" and "first_end does not notify".
- Sequence 28: record `unwritten` at each offer (spurious wakes cannot hide a double offer); wait for `X`'s `returned` and `reached` #3 before opening `X`'s gate.
- Sequence 17: KP per R-2; F uses `device.calls()` as the pre-gate acknowledgment and reads `bursts` after `finish()`.
- Sequence 3: `ThreadedProvider::hold_after_take` (`paced.rs:505`), the end requested from the data thread so `stop_early` then `FreezeDispatch` both run; say when the gate opens.
- Sequence 20: `on_cut_done` guarded to act once (it fires in step 6 and in `assemble_manifest`); 20(a) admits a second burst of the unwritten waveform. Sequence 21: assert `run.transitions` and `termination.reason` (no Manifest `modes`). Sequence 16: an `offered` channel from the test keeper. Sequence 18: the rename's pass path beats RS-8a's deadline; "remove the `.part` it created".
- PE-54: say that the `unwritten == 0 ||` clause must stay in the code (or the row deadlocks); PE-67's filter selects only helper-submitting tests.
- Typos: S1 list adds PE-14b, S3 list PE-73b, S1's test summary drops sequence 1.

---

## Phase 10 E S1 — sub-step review dispositions (orchestrator, 2026-12-08)

Reviews: Opus high (`opus-s1-review.md`, FAIL, 1 major, 8 minors), Gemini 4 Neon (`neon-s1-review.md`, FAIL, 3 majors, 5 minor groups). Production code: both found no defect. Every finding adopted; none rejected. Decided by the orchestrator.

## Majors
- **PE-77 survives (Opus M1 = Neon M1):** `sb_19a_absent_is_count_and_the_body_states_it` adds `{"policies": {}}` and `{"policies": {"failure": {}}}` cases that must hash and state like `count`.
- **Sequence 3 on the device-paced rig (Neon M2, Opus m3):** extend `ThreadedProvider` (`tests/support/paced.rs`) with a transmit stream and clock declaration, then run sequence 3 as planned: G1 popped and held (`hold_after_take`), G2 queued, the end requested from the data thread so `stop_early` and `FreezeDispatch` both run, gate opened after the second `FreezePoint::Done`; assert the counter at each reading, `termination.undelivered == [G2]`, `admitted == 2`. Keep the Simulation test if it pins something else, else replace it.
- **Session `hash` in force (Neon M3 = Opus m1):** `sb_19a_a_session_spec_sets_the_mode` places a component and submits a generated burst (`ProbeExecutor::sharing_submitter`, as in `coordinator.rs`), asserts the Provider's line carries `ContentHash::of_bytes(..)` and `admitted == 1`; fix the comment and the report's claim.

## Minors
- Sequence 5 (Opus m2, Neon 3): step only `radio`, then admit to `radio2`, as the plan says; a row for "reset to 0 at pop" (or the existing PE-06c retargeted so it is not PE-05's twin; narrow its filter).
- Sequence 6 (Opus m4, Neon 3): the empty waveform reaches the Provider and its refusal is observed, or the test is renamed to what it checks.
- Sequences 10, 11, 23 (Neon 3): `in_flight() == 0`; `Dispatched` Debug and equality across two allocations and the schema's nested `Action.waveform`; `SessionSpec`/`connect_session_spec` refuse `"bogus"` with the reason.
- PE-11 (Neon 1): mutate the refusal away (`if let Some(carried) = &carried {` form), not the code string.
- Doc comments and schemas (Opus m5, Neon 2): no `RS-44d` and no `BurstRecord` hash claim before S2/S3; regenerate.
- Specs (Opus m7, Neon 4): KC-24's place of the bytes rows stated exactly (which row before step 7's refusals, which after), with a test pinning row 2's position or the claim removed; KC-24a's Abort sentence covers `submit_generated` (D-c); MR-32's sentence fixed.
- Opus m8: the missing-bytes refusal says what is missing (not "not an input of this Run") if a Provider can reach it; else a note.
- Maintainability (Opus m6, Neon 5): `generated_in_flight_limit` a plain `u64` set at assembly; `GeneratedBytes.computations` and its increment under `cfg(feature = "testing")` (PE-17's killer runs with `testing`).
- Surviving or broken rows from the full mutation run before the review (`s1-mut/`): see the fix brief.

---

## Phase 10 E S2 — sub-step review dispositions (orchestrator, 2026-12-08)

Reviews: Opus high (`opus-s2-review.md`, PASS, 0 major, 7 minors, 3 notes), Gemini 4 Neon (`neon-s2-review.md`, FAIL, 2 majors, 8 minors). Full mutation lists on the S2 tree: 4797/4800; not passed: PD1-17 and PD1-18 (COMPILE ERROR: `Out` has no `insert`/`clear`), G09 (known). Workspace tests green. Every finding adopted unless stated; decided by the orchestrator.

## Majors
- **Neon M1 — PE-31 and PE-34b must not declare `"kill": "bound"`.** The Direct rig's `fake()` forces `ClockMode::Manual` (`crates/ezsdr-radio-uhd/tests/common/mod.rs:591`), and the run reported `real_clock: false` for both. Remove the declaration. (Opus's note that the declaration is required is **rejected** on this evidence.)
- **Neon M2 (= Opus m5) — `ezsdr.generated` through the real Executor path.** `nx_06_*`'s refusal examples use the real check id `ezsdr.generated` (and `nx_06_a_refusal_is_dropped_counted_and_reported` gains that case); add the plan's acceptance test A: the test generator pushes past a small `GeneratedLimits` in-flight cap through `NativeExecutor` and the Kernel's admission, and the Manifest has `ezsdr.COMPONENT_ACTION_REFUSED` (warning, `check == "ezsdr.generated"`) on the component's row while the turn's next push is still admitted; spec 14's N2 and NX-6 test row name `ezsdr.generated`.
- **PD1-17, PD1-18 (mutation run) — retarget** so each compiles and makes the same wrong behaviour as before (the Reactor answers one step's PDUs in reverse order; answers only the last). Use the code's own iteration, not a new production method added only as an anchor (AGENTS §9 maintainability 5).

## Minors (adopted)
- Sequence 13 A as one same-Spec differential (Neon 1): the same two-channel mixed input + generated Spec on a Mock and on a FakeDevice profile, `(waveform_len, waveform_hash)` compared row by row; keep the oracle checks.
- No `keep` in `BurstRecord.waveform_hash`'s doc or schema before S3 (Opus 4, Neon 2); regenerate.
- The `Component` doc line back on `Component` (Opus 3, Neon 3).
- Sequence 26's Mock test: a non-zero pattern and a decoded-sample check across wraps (Opus 6, Neon 4).
- Stale texts (Opus 1, Neon 5): spec 02 S11 and its Changes row; spec 07's Changes row for RM-13's wording; MR-32's Test line names its two tests; `burst.rs` comments ("three fields", the repeated waveform's length, "carries neither"); `kernel_surface_allow.txt`'s "three fields".
- PE-41 duplicates phase 5's E15 (Opus 2): remove PE-41 (E15 stays).
- Sequence 1 with two channels (Neon 6), or say in the plan why sequence 13 covers it — two channels preferred.
- PE-33b/PE-33d anchors narrowed (Neon 7).
- `Generator::on_timer` with `token == 0` and `prepare`'s `PERIOD_NS ≥ 0` check (Neon 8).
- Opus m7 (repeat the three new FakeDevice tests 20 times): only if a test runs on the real clock (`fake_real`); on the manual clock it is pure, so state which.
- Opus note (a repeat switch's new record carries the new waveform's hash: correct by construction, untested): add the assertion to an existing switch test if one is at hand.

## After the fix round (orchestrator)
- Sequence 13 A's same-Spec differential and sequence 1's two channels at Run level: **not built, accepted** (decided by the orchestrator, as Opus judged): both Runs are checked against one oracle independent of the Kernel's hasher, and two channels are pinned on both Providers by the M and F tests. A new rig for one comparison is not worth it.

---

## S3a — dispositions (orchestrator, 2026-12-08)

Reviews: Opus high (`opus-s3a-review.md`, FAIL, 3 majors, 8 minor groups), Gemini 4 Neon (`neon-s3a-review.md`, FAIL, 6 majors, 7 minors). Full lists on the S3a tree: 4834/4835 (G09, known) — `s3a-mut/run.log`.

## Back to the owner (AGENTS §9: a review refutes an owner decision's premise)
- **Opus M2 + M3 → OQ1′.** A stepped wait on the control thread (inside `advance_to`) is reachable by no client stop, `finish` or lease check (all `&mut RunHandle`); only `disconnect_signal`, a no-op under a Detached Lease (run.rs:392); a wait in the start round (pipeline.rs:401) precedes the handle and the server's watch (ezsdr-server/src/lib.rs:337). Kernel facts VERIFIED by the orchestrator; the server's one-request-at-a-time handling INFERRED. Recommended to the owner: bound each stepped wait at 5 s (RS-8a's value); past it keeping stops for the Run (as on hardware), recorded as a cleanup failure; the end-request release stays. Owner's answer (2026-12-08): recommended accepted — OQ1′ in owner-decisions.md.

## Adopted (decided by the orchestrator)
- Opus M1: `hand_over` decides offer (`!closed && (unwritten == 0 || fits)`) before release (`ending || closed`) before wait; a fitting C after an end request is offered and kept (29(a)/(d) case); PE-82b re-checked.
- Neon M1 + Opus minor (count after seal): a `pending` count (accepted, not yet handed over) so `seal` charges every accepted-but-unanswered waveform; a test where a waiter is woken but not yet rescheduled when `seal` runs (hook), and the pre-`hand_over` window.
- Neon M2 + Opus minor: no `Probe::read` (nor any coordinator lock) inside a hook called under the keep mutex; `watch_waits` reads only what needs no lock.
- Neon M3 + Opus m1, m2: write sequence 17's F test (`uhd_generated_a_device_paced_run_books_the_burst_while_the_keeper_is_blocked`) and sequence 3's keep half (`rs_44d_a_waveform_dropped_at_the_freeze_is_still_kept`).
- Neon M4 + Opus m5: 29(c) accepts either order of `Submitted(B)` and `Parking` on separate channels and asserts the exact StopCause (Policy vs Abort "test"); 28 tolerates spurious `Reached` and ties the re-park to Y's thread id.
- Neon M5 + Opus m6: spec 03's grammar line gains `keep`; RS-6's step-5 table row; RS-42's step-5 exception; KC-24a's "one lock" sentence and its Test clause made consistent with `store`/`freeze_hook`/the keep record; RS-44d's Test line names the OQ1 test; MA-14a "in a Run that is not device-paced".
- Neon M6 + Opus m8: the RS-42 acceptance test observes that the slow Run waited (hook/gate, no sleep as oracle) and asserts the `bursts` row count before comparing; 31's keep half asserts no `bursts` row for the refused burst; sequence 1's keep half asserts `waveform_len`/`waveform_hash` on the rows.
- Neon minors 1 (Seq 16 `try_recv` before release, ActionIds compared), 3 (`first_end` takes the keep record so R-3 lives in one place), 4 (dead `TestKeeper` helpers removed), 5 (lookup by hash, not a scan), 6 (PE-59/PE-64 anchors minimal; PE-84 description), 7 (MA-14a wording).
- Opus m7: one limits type (re-export under `testing`), no duplicate `generated_in_flight_limit`, unused `answered` return, doc comments, `saturating_sub` in `seal`.

## Not adopted
- Neon minor 1, sequence 4's keep half (no offer after a step-7 refusal): not in S3a's list; folded in only if cheap — the implementer decides, says which.
- S2 minor 2's `mock_channel.rs:462` (stays; type mismatch, both reviewers accept).

## Fix round 1 re-check (2026-12-08): Opus PASS (0 majors, m1–m6), Neon FAIL (M1–M3, 6 minors). Decided by the orchestrator
- Adopted: Neon M1 (29(c), abort case: submit the Abort before spawning `drive`, so the race cannot deadlock); Neon M2 = Opus m1 (PO-11 states the stepped-wait bound in `coordinator/keep.rs` as an exception visible only as a cleanup failure; `po_11_…` scans Simulation files for `wait_timeout`, exempting `coordinator/keep.rs` and `coordinator/state.rs:79` by name, both still scanned for the other tokens); Neon M3 (sequence 17's F test lowers `keep_unwritten_bytes` so the bound is reached: sends 2, offered 1, `kept` 1, `not_kept` 1, both `bursts` rows; it must fail under PE-58).
- Adopted, wording (the owner decided "one wait over 5 s"; Opus m2): the cleanup failure, RS-42 and RS-44d say a submission waited 5 s for the keeper, not that the keeper was silent (a slow, still-writing disk reaches it too). KL-57 says the same at S4.
- Adopted minors: Opus m3 (design.md's sentence on `outstanding` falling only after step 1 — the orchestrator fixes design.md), m4 (test (c) uses a bound well above the runner's load, not the real 5 s), m5 (KC-24a names the testing-only hook mutex taken under the keep mutex); Neon minors 1 (`GeneratedLimits` behind `testing` again via a re-export), 2 (hook docs: the extra call at timeout; `on_keep_wait`'s lock warning), 3 (`KeepReading.released` doc), 4 (PE-88 constant 3600 s), 5 (accepted as is — the OQ1′ tests release A after the call returns; 29(b) covers a wedged A at step 5; no change), 6 (RS-44d lists the wait bound with the other stop triggers).
- Not adopted: Opus m6 (`silent`/`stopped`: two facts — `silent` names the failure line, `stopped` the state; noted for the Phase 8-end-style maintenance list only if a third reader appears).

## Fix round 2 re-check (2026-12-08): Neon PASS (0 majors, 2 minors). Decided by the orchestrator
- Both minors fixed by the orchestrator (comments and plan text only, after the implementer exited): the F test's comment says how PE-58 fails it (B is still booked; the keep record shows it unwritten or step 5 times out); PO-11 and the scan's comment say that reaching the wait bound stops keeping, recorded in `kept`, `not_kept` and a cleanup failure.
- The implementer's third `wait_timeout` exemption (`store/seam.rs`, a test-support hang bound) adopted; Neon checked it is not in a default build.
- Mutation after fix round 2: 4840/4842 (G09 known; S4B-48 ERROR with an infra marker, a bench-tool row S3a does not reach, killed when rerun alone). Comment/plan-text minors fixed after the run (no row anchors them; rules.py 0 problems).

---

## S3b sub-step review — dispositions (orchestrator, 2026-12-08)

Reviews: Opus high (`opus-s3b-review.md`, FAIL, 1 major, 8 minors), Gemini 4 Neon (`neon-s3b-review.md`, FAIL, 4 majors, 8 minors). Decided by the orchestrator.

## Adopted
- **M1 (Opus M1 = Neon M1): the rename overwrites a foreign `generated-<m>.cf32`** (EA-8, OQ2). Publish with `std::fs::hard_link(part, path)` (fails on an existing name) and then remove the `.part`; on a link error remove only the `.part`; if removing the `.part` fails after the link, remove the final file it linked and report the attempt failed. A filesystem without hard links makes every attempt fail and report (fail-safe, accepted). Test: a foreign `generated-0.cf32` → that attempt fails, the foreign bytes stay, a second child Run keeps under `generated-1.cf32`; row `hard_link` → `rename`.
- **Neon M2 = Opus minor 1: EA-13b sits between EA-13a and its `*Test:*` line.** Move it below; give it an indented `*Test:*` line naming the test that checks its sentence (Opus minor 2); cite it where the tables cite EA-13.
- **Neon M3 = Opus minor 6: "published before `written`" is not observed.** A seam hook immediately before `written` asserts the final file exists and the `.part` is gone; a row moving `written` before the publish. Replace the racy `try_recv` oracle.
- **Neon M4: PE-83 is a synthetic sleep.** Replace with a real join mutant (the mutant's `old`/`old2` keep the thread's handle and join it in `close()`; no production scaffolding), killed by the wedged-keeper test within its bound.
- **Opus minor 5 = Neon minor 8: `close()` and the `.part` cleanup have no row.** Make `close()` observable (a test where the server is still alive but its Run has ended and the keeper's channel must be closed — see the next item) and add rows for `close_keeper()` and the `.part` removal.
- **Neon minor 3: a Spec Run and `disconnect` leave the keeper idle until the server drops.** Close the keeper right after a Spec Run finishes and at `disconnect` (non-blocking).
- **Opus minor 3, Neon minor 2: PO-11's "only as a step-5 cleanup failure" contradicts RS-42.** Align the three sentences (PO-11 text, `governance.rs:221`, `keeper.rs:2`) with RS-42.
- **Opus minor 4: `keeper.rs` is exempt from all of PO-11.** Exempt it only from the `thread::Builder` pattern; the clock/map scan still applies.
- **Opus minor 7, Neon minor 6:** EA-8's exit sentence says the exit still waits up to step 5's 5 s; EA-15 cross-references it (or the table cites EA-8).
- **Neon minor 1:** bind the `TempDir`s in `generated_keeper.rs` (no leaked /tmp directories).
- **Neon minor 4, 5:** drop the file handle after the write; name the right path in the error; drop the `feed` guard before calling into the Kernel.
- **Neon minor 7:** the `test-support` comments name both users.

## Not adopted
- Opus minor 8 (`sync_all` before the rename): the capture Sink does the same; not S3b's to change. To the Phase 8-end maintenance list if wanted.

## Mutation
Full lists before this review: see `s3b-mut/` (result appended when the run ends).
- Result: 4852/4853; the only one not passed is phase7/G09 (a known survivor).

## Fix round 1 re-check (Opus `opus-s3b2-review.md` PASS, 0 majors, 5 minors; Neon `neon-s3b2-review.md` PASS, 0 majors, 3 minors) — decided by the orchestrator
- **Opus minor 1 (a filesystem without hard links makes every keep fail; user-visible):** removed rather than listed. Publish by reserving the final name: `File::create_new(path)` (an existing name fails the attempt and is left alone), write the `.part` (`create_new`), then `rename(part, path)` over the keeper's own empty reservation. Every failure removes only what this attempt created (the `.part`, the reservation). Works on any filesystem; no KNOWN_LIMITATIONS entry. A crash between reservation and rename leaves an empty unlisted file (harmless, never in a Manifest). Rows: the reservation `create_new` → `create`/no reservation (killed by the foreign-final-file test), the reservation not removed after a failure.
- Opus minor 2, Neon minor 1: PO-11's sentence ("shows in a Run's record only when…" → the wording of the other two) and the missing "and".
- Opus minor 3: a row for the `.part` removal after a successful publish, if it still exists in the new shape.
- Opus minor 4, Neon minor 2: PE-83 as two short anchors (`old`, `old2`), same mutant.
- Opus minor 5, Neon minor 3: "rename" wording made true for the new shape everywhere (tests, test table); spec 16's Changes row lists every rule touched (EA-4, EA-13).

## Fix round 2 re-check (Neon `neon-s3b3-review.md` PASS, 0 majors, 4 minors; rows 23/23 killed) — all four adopted by the orchestrator, minor-only (no further re-review)
- PE-70 retargeted to write straight to the final name (skip the `.part`) so it tests the named defect without the 10 s bound; keeper.rs doc comments (`:6-7` the crash leaves the `.part` too; `:32` "renamed over the reservation"); PO-11's clause made grammatical; spec 16's table row for the foreign-final-file test.

---

## Stage E code review — dispositions (orchestrator, 2026-12-08)

Reviews: Sol 6.2 (`sol-code-review.md`, FAIL, 3 majors, 3 minors), Gemini 4 Neon (`neon-code-review.md`, PASS, 0 majors, 7 minors). Decided by the orchestrator unless marked owner.

## Majors (Sol)
- **M1 — after an end request, whether a stepped waveform is kept depends on the writer's timing (RS-42 broken).** R-1's "offered as soon as it fits, whether or not an end was requested" is replaced: **once an end request is set, a stepped submission that has not been offered is released, never offered, whether or not it fits** (counted as not written; not a failure). The kept set after an end then depends only on the order of submissions and the end, not on when the writer answers. RS-44d, `keep.rs`'s doc and the R-1 text in spec 06 KC-24a (if it repeats it) follow. Test: Sol's counterexample (limit 3; one turn pushes [A(2), Abort, B(2)]) run with A acknowledged before B's hand-over and after B returns (within step 5's deadline): both give `kept == [A]`, `not_kept == 1`, the same count line. Row: restore the fit-before-end order → killed.
- **M2 — a wedged keeper accumulates a fresh 256 MiB backlog per child Run.** The server's `FileKeeper` bounds the bytes it holds across all Runs (offered to it and not yet answered) at `GENERATED_KEEP_UNWRITTEN_BYTES`: the count rises at `offer` and falls **before** `written`/`failed` is called; an offer that would pass the bound is answered `failed("the keeper is <n> bytes behind")` at once, without queueing. Within one healthy Run the Kernel's own bound keeps it below this, so it trips only when an earlier Run left a backlog. Test: Sol's sequence (keeper parked in child 1's first write; child 2 offers more than the remainder → its offer fails at once, the keeper's held bytes stay ≤ the bound, child 2's Manifest says why). Row: the bound check removed → killed.
- **M3 — the rename can replace a foreign file put at the reserved name after the reservation.** The keeper **writes the final file directly**: `create_new` on `generated-<m>.cf32` (an existing name fails the attempt, left alone), `write_all` through that handle, then `written(uri)`; no `.part`, no rename, so the keeper never replaces anything at any moment. On any failure or a refused `written`, it removes the path only if it is still the file it created (same device and inode as its handle, `std::os::unix::fs::MetadataExt`); otherwise it leaves it. A crash leaves a partial `generated-<m>.cf32` that no Manifest names (the list is the truth). EA-8a, the test table and the KL-57 draft's "Names" paragraph follow (**owner**: the KL text changes). Rows of the `.part`/reservation/rename shape (PE-70, PE-71, PE-71b, PE-93, PE-94, PE-100, PE-101, PE-102 and any other) are retargeted to the new shape or removed when their behaviour is gone; tests of the old shape likewise. New test: a foreign file swapped in at the path while the keeper is parked before `written`, then `written` refused → the foreign file stays.

## Minors
- Sol 1 (a non-UTF-8 runs directory gives a kept URI `read` cannot open): the server refuses a `runs_dir` whose path is not valid UTF-8 when it is configured (an `ezsdr.input`-class error naming the path), with a test; Rust embeddings only.
- Sol 2 (KL-57 draft: the refusal is when the **sum** of untaken bytes would pass 1 GiB; a disconnect during the initial stepping round does not release, the bound does): fix the draft (**owner** reads it with M3's change).
- Sol 3 (sequence 13's two-channel case at the Run boundary): add the two-channel end-to-end case (Mock; FakeDevice if its fixture allows), asserting `size_bytes / (8 · waveform_len)` = 2.
- Neon 1: RS-44d's parenthesis corrected as decided (owner-decisions "KL-57's text").
- Neon 2: `GeneratedWaveformsSection::kept`'s doc; schemas regenerated.
- Neon 3: a two-waiter test of the silence timeout (both released, one `timed_out`), rows for `notify_all` and `state.silent`.
- Neon 4: the oversize case pushes a later waveform and asserts it is not kept.
- Neon 5: spec 06's public-surface block lists the new constants and `GeneratedLimits`.
- Neon 6: remove the `"u64"` leftover.
- Neon 7: `on_keep_wait`'s doc says only `Parking` holds the mutex.

## Fix round 1 re-check (Opus `opus-codefix-review.md` PASS 0 majors 9 minors; Neon `neon-codefix-review.md` FAIL 2 majors 6 minors) — decided by the orchestrator
- **Neon M2 (adopted, major): a helper thread can offer after an end and after step 5 returned** (`first_end`/`request` set `shared.end`, release it, then call `keep.note_end()`; `cleanup()` can run steps 1–5 in that gap). `RunHandle::cleanup()` (and any other path that proceeds on `shared.end` being set) calls `keep.note_end()` before `run_cleanup`, holding no lock; a test drives Neon's sequence through a seam in the gap (the end stored, `note_end` not yet called), asserting B is released, not offered, and the Manifest is the same whatever the keeper's timing; a row removing the new `note_end` call.
- **Neon M1 = Opus 1: PE-81 is equivalent** — remove it (PE-86 covers the behaviour).
- Opus 2 = Neon minor 1: PE-95 made behavioural (`write_all` after `written`, an `old`/`old2` pair).
- Neon minor 2: PE-76 retargeted to the I/O-error test where attempt 1 would reuse `m = 0`.
- Neon minor 3: a row for `!state.silent` in `may_offer`, killed by Neon's clock-free sequence (C held at `on_hand_over`, B times out, A answered, C must be released). The `notify_all` and the wait-predicate `state.silent` stay without rows (equivalent without a clock; Opus agrees).
- Opus 4: a row for the held-bytes decrement after a failed write (the I/O-error test with a small bound).
- Neon minor 4: the cross-Run bound with `fetch_update` + `checked_add` (no transient overshoot, no overflow); an offer is refused when the held bytes are already at the bound even for 0 bytes.
- Opus 5, Neon minor 5: the non-UTF-8 refusal is an `ezsdr.input`-class error (listed for the owner at landing); the canonical-path check is tested (UTF-8 relative path under a non-UTF-8 directory) and removes the directory it created before refusing.
- Opus 3, Neon minor 6: the new tests named in RS-44c, RS-44d, EA-8 (and EA-8's UTF-8 sentence); the stale `.part`/rename strings in tests.
- Opus 6, Neon minor 6: KL-57 draft — a release adds the step-5 count line to `cleanup_failures` (not "without a failure"); "a new waveform"; mark both [CHANGED].
- Opus 7: RS-44d's "does not stop keeping" next to "offers nothing after an end" made unambiguous.
- Opus 8: RS-42's exception also covers an earlier Run's backlog refusing this Run's offer (M2).
- Opus 9: `plan/phase10/00-overview.md` row E, the S3b entry and F-Q2's parenthesis in `01-design.md` describe the in-place write.

## Fix round 2 re-check (Neon `neon-codefix2-review.md` FAIL, 1 major, 3 minors) and the full lists (4860/4862: PE-80b and the known G09) — decided by the orchestrator
- **Neon M1 (confirmed by the full run): PE-80b survives** — `cleanup()`'s new `note_end` wakes the helper too. Make `rs_44d_a_first_end_from_another_thread_releases_a_waiter_parked_on_a_helper` (abort_action = false) observe the release before the driver reaches `settle()`/`cleanup()` (hold the driver at a point before settle, e.g. `Point::Withdrawal`, and require `Submitted("B")` there), or test `first_end` against the keep record directly; PE-80b must be killed.
- Neon minor 1: the silence-drain test holds C at `on_hand_over` before B is submitted (no race with the 300 ms bound under load).
- Neon minor 2: `01-design.md:668` says Sol M3.
- Neon minor 3: `on_end_stored` called only when the end is actually set, in both setters (or its doc says otherwise); EA-8's "and the Session directory is not left behind"; the KL draft header's stale "reserve-then-rename".
