
<!-- from c1-dispositions.md -->

# C-1 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: c1-opus-review.md (O: 1 major, 8 minors), c1-terra-review.md (T: 3 majors, minors).

Adopted:
1. O-M1 (a pending timer wake moves a Simulation Run's end): split. Stage C: a component's `Stop` cancels its pending timer wakes (keep each `ScheduleHandle`; `ctx.time.cancel`), and `Executor::stop`/`cleanup` cancel any left; test: Stop a component with a timer pending far ahead, advance the manual Authority past it, no wake left and no callback. The drain's extension past a Run's stop by any Module wake is filed as #135 (Kernel, pre-existing; design note in stage C′ or before the freeze). Add one Ceiling line to the KL-24 draft: in Simulation a component timer still pending when the Run is stopped is fired by cleanup's drain and moves `termination.at` (#135).
2. T-M1 + O-m2 (MA-14b test vacuous): each Action's effect is observed independently at the `recv()` that follows it, an `UpdateParameter` included (queue SetTimer(50), UpdateParameter, Stop(d), SetTimer(60); at each receive boundary the previous one's effect is visible).
3. T-M2 + O-m1 (mutual-update test scripted): the two components derive their next update from the parameter value they observe; a delayed application changes the sequence and fails the test. Keep the apply-only assertion.
4. T-M3 (stopped component vs Command/Emit): decided: kind first — `Command`/`Emit` fail the step whatever the component's state; NX-7 and NX-8 state that exception; the goal text "Actions to it are dropped" means UpdateParameter/SetTimer/Stop.
5. Spec text (O-m4, O-m5, T minors): NX-11 states the class-specific use of `t` (block_boundary checks t's domain; fixed and atomic_realtime ignore t) and the test pins it; the undeclared-key diagnostic is NX-11 in both text and code; NX-5's "empty out" → the turn's `out` (on_timer then step); N7 says the whole turn; MA-24's Test line names the new apply tests; spec 14 line 22's contradiction; NX-5's progress wording (applied or dropped Actions count).
6. O-m6: the unrelated-domain error names the component and the Action kind.
7. O-m3: the comment at apply.rs:162 (admission makes an update to a fixed key unreachable — say that).
8. O-m8: one place decides the Command/Emit refusal; PC23 gets a killer outside the stopped case.
9. O-m7: move `native_executor.rs` onto `tests/common/mod.rs` (mechanical; no assertion changes).
10. T minor (C7 link reads): remove the claim from the plan or count reads on the NullLink; say which.

Rejected: none.

<!-- from c2-dispositions.md -->

# C-2 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: c2-opus-review.md (PASS with 6 minors), c2-terra-review.md (FAIL: 3 majors, 2 minors). Terra ran on the second Codex account.

Adopted:
1. T-M1: C10 (or a separate Spec Run test) gets two same-instant `set_timer` entries for ONE component, tokens 1 then 2, and observes the callback order through the Trace wrapper (token 1 first). Avoid the overlapping bursts however is simplest (e.g. the Beacon pushes its burst at `at + lead + (token-1)*spacing`, or only the trace is asserted for that component); keep the cross-component pair too, and schedule `beacon2`'s entry FIRST so the pair pins component-id order, not arrival order (O-m2).
2. T-M2: C10 records the complete submitted Action (its full value, e.g. `{:?}` or the serialised form) with its id and compares the two Runs on that; keep the short descriptions for the literal-order assertion. The burst comparison compares the full BurstRecord, not target and count.
3. O-m1: C8 asserts the failure's instant (termination.at = the first step that read it: root tick 0 today) — i.e. not held to its instant.
4. T-minor: C8 checks the exact first fragment of the Island, not any nonempty prefix.
5. T-minor: C1 states its block-boundary precondition: observe it if cheap (e.g. a trace of the responder's block first-sample time), else assert the fixture's block size against the Mock configuration it comes from, so a fixture change fails visibly.
6. O-m3: reword beacon.rs:6-7 (period read at `until`, UC-5). O-m4: drop `let _ = artifact;` and the import. O-m5: rig.rs:197-198 doc names the Beacon.
7. O-m6: `Traced` and `Recording` move into a shared test module when C-3 needs them (no third copy). The carrier helpers copied from reactive.rs stay until #74 lands (it touches reactive.rs); logged for a follow-up after #74.

Rejected:
- T-M3 (a second PC29 row for a lookup at the detected sample): C1's update lies between the block start (10 000) and the PING onset (10 046), so a lookup at the onset uses the new value and moves the PONG (17 046 vs 15 046, Terra's own arithmetic); the test kills that implementation by construction. A row for it would need the production loop restructured only to give the mutant an anchor (AGENTS §9 maintainability 5). PC29 at `_until` stays; the plan's PC29 text is updated to say so.

<!-- from c3-dispositions.md -->

# C-3 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: c3-opus-review.md (FAIL: 1 major, 3 minors, notes), c3-terra-review.md (FAIL: 3 majors, 3 minors). Terra on the second Codex account.

Adopted:
1. O-M1 + T-M3 (Stop test red on correct code after a data-thread stall): move the Stop to ≥ sample 150 000 so a pending timer is the usual case, AND judge from the receipt trace: when the Stop is received in the same queue drain as (or before) the first due timer, zero fired timers is the correct outcome; otherwise ≥ 1 timer fired before it and none after. No fixed-margin assertion.
2. T-M1 (first eligible block not observed): observe the value on the first block whose first sample is ≥ the update's instant after its receipt — e.g. record, through the shared trace, the responder's turnaround lookup per block (block first-sample time, value, thread), or put an independently detectable PING in that block. A delayed application by any number of blocks must fail.
3. T-M2 (late control thread): record the update's receipt in the same ordered trace; the expected value for each block is derived from whether the receipt preceded that block's step (old value before receipt is correct). If the receipt comes after every PING's block, the test reports INCONCLUSIVE naming the receipt order, not a FAIL; a wrong value after receipt is a FAIL.
4. T-minor (thread): the trace records the thread of the update's receipt and of the lookups; the test asserts `ezsdr-data`, so the spec's claim holds.
5. T-minor (INCONCLUSIVE wording): the INCONCLUSIVE message says it can also come from a Kernel/Executor regression, not only a fixture change.
6. T-minor (gaps): `onsets` asserts the capture has one continuity segment (no gap) before converting offsets.
7. O-m1: drop `nx_12_a_scheduled_timer_fires_on_the_first_eligible_pass_and_chains` from UC-5's producer line (it updates no `period_ns`; the harness tests remain UC-5's evidence).
8. O-m2: restore the Q13 Ceiling in kl-draft.md (a stopped component's input links are no longer read; they drop or back-pressure by their policy); only the #135 line was to be withdrawn.
9. O-m3: NX-11's Test line drops "after the calibration test"; the update test checks its boundaries itself through BlockLog.
10. O-note: `observe/mod.rs:110-112` comment — every Run that uses `Traced` or `recording()` writes the shared trace, so it must hold the lock.
11. Orchestrator: the Changes rows dated `2026-12-06` (design/05-module-api.md:460, design/14-native-executor.md:190) → `2026-12-05`.

Rejected: none. (O-note: PC37/PC39 repeating PC29/PC19's mutants with the end-to-end killer — kept.)

<!-- from c4-dispositions.md -->

# C-4 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: c4-opus-review.md (PASS, 5 minors), c4-terra-review.md (FAIL, 2 majors, 2 minors). Terra on the second Codex account.

1. T-M1 = O-m3 (a timer due before a later Provider tail fires `on_timer` in that drain round): REJECTED as a code change, text fixed. A drain round at a Provider's tail instant is Run time the tail legitimately reached; consumers are stepped there to take the tail, and a component timer due by then fires there like any due timer (dispatch is frozen, so its Actions do not escape). #135 was Run time moved BY a consumer wake; the principle in n135-note.md is restated as "after step 1 no consumer wake moves Run time". NX-12 / NX-8 / MA-5a text says exactly that (Opus m3's sentence at design/14:113 qualified). MockRadio books its tail at the stop instant, so shipped Modules do not reach it.
2. T-M2 = O-m2 (an in-flight consumer booking reached by an RS-8a-abandoned drain before its cancel): ADOPTED in part. The wrapper's fired-callback checks the list's `closed` flag and does not call the consumer's callback once step 1 has run (so no consumer callback runs after the stop, whatever the timing); test it (e.g. with the `fire_at_once` hook firing after the close) and add a row removing the check. The residual — Run time may still move to such an in-flight booking in that abandoned-drain window — is stated in the spec, not fixed (needs an abandoned drain plus a consumer booking in `stop`; no shipped Module does). Fix the inaccurate sentence "the only booking off the control thread is a cleanup step RS-8a abandoned": every cleanup step runs on its own step thread (run.rs:578-582).
3. O-m1: the Simulation consumer-wake rule leaves KC-46a's device-paced subsection: a new rule id (never used before) next to KC-24a / under RS-6's step 1 reference, with its own Test line; KC-46a keeps a one-line pointer if needed.
4. T-m4: RS-6's text distinguishes the coordinator's closed-list no-op wakes from consumer wakes (cancelled).
5. O-m4: state.rs:209-222 docs describe both entry kinds of `wake_list` and why a closed list drops one (paced.rs:205-207) and cancels the other (consumer_time.rs).
6. O-m5: a row dropping `Role::Executor` at pipeline.rs:626, killed by `rs_06_step_3_an_executors_pending_wake_does_not_move_run_time`.
7. T-m3: the plan's row-to-test mapping matches what each row's filter runs (PC40, PC42, PC46/PC53); add filters or correct the text.
8. O-notes: a comment that `!device_paced()` is Simulation because KC-2 refuses RealtimeEmulation; reword "one such an instance books" (design/04:135).

<!-- from sol-dispositions.md -->

# Stage C — Sol code review dispositions (decided by the orchestrator, 2026-12-05)
Source: sol-code-review.md (FAIL: 4 majors, 4 minors). Main Codex account.

1. S-M1 (SimEngine `cancel` drops the removed closure under its state mutex; a closure whose Drop calls `now()` deadlocks `finish()`): ADOPTED. `EngineTime::cancel` (crates/ezsdr-sim-engine/src/lib.rs:101) removes under the mutex and drops after releasing it; audit the engine's other paths that drop a Module closure under the mutex (advance, schedule refusal) the same way. Regression through `SimEngine` (a Sink wake whose closure's Drop calls `now(primary)`, Run finished before it fires; `finish()` returns). Mechanism note in the review record: the same shape as `mech:supplied-callback-under-lock` (an engine lock held across Module code), answered by the rule's remedy.
2. S-M2 (an abandoned freeze lets the drain advance to a consumer wake, or lets a callback run before the list closes): ADOPTED. (a) The consumer callback is inert from the moment dispatch is frozen (step 1's start), not from the list's close. (b) The Simulation drain advances virtual time only after step 1's consumer-wake cancels have completed (a flag set after the cancel loop); if they have not (step 1 abandoned), the drain makes one round at the current instant and records nothing new. Tests: both pause points (Authority `cancel` paused; freeze paused after dispatch frozen and before the list closes) with gates; KC-24b's Ceiling text corrected to what remains.
3. S-M3 (a secondary-root round's `until` vs a primary-root timer → unrelated-domain error, `Failed{run}`): FACT FIRST. Before coding, report: which Authorities in the tree govern several roots in the Simulation class and whether a round's `until` can be on a non-primary root there (TM-16b, stepping.rs:475), with path:line; and propose the minimal rule (e.g. a timer or update on a root unrelated to the step's `until` is neither due nor an error at that step). The orchestrator decides before code.
4. S-M4 (FakeDevice update test: PC37 can survive a short delay; correct code can go INCONCLUSIVE): ADOPTED. Control the ordering in the fixture rather than judge after the fact — e.g. hold the FakeDevice's manual clock until the update's receipt is observed — so that the PONG-2 pass has received the update and has `until >= E` by construction, and PC37 is killed whatever the scheduling. If that cannot be done, report before weakening anything.
5. Minors, ADOPTED: (a) instant comparison without narrowing to the other domain's tick range, and a checked `floor + 1` in `wake` (instant.rs:13, lib.rs:426), with unit tests at the edges; (b) the MA-14b test also observes a VALID update inserted before the next `recv()`; the FakeDevice timer test asserts the first deadline against `FIRST` and the Run's clock origin; (c) PC27 gets a twin for the unknown-component branch (or is retargeted), PC28 becomes a pure move; (d) KC-3's text (Executors and Sinks of a Simulation Run get the wrapper), and kl-draft.md: Command/Emit after Stop still fail; no promise of exact Simulation firing for timers between root ticks or received late.

## Round result and item 3 decision (orchestrator, 2026-12-05)
Items 1, 2, 4, 5 applied (61/61 rows killed). Deviations accepted: the MA-14b valid-insert observation is not made (only a component's step can see an insert; no test-only accessor in production code); item 1's regression is at the SimEngine level, where the fix is; ManualTimeAuthority's and the UHD DeviceAuthority's `cancel` got the same drop-after-release without rows of their own (benign reordering; noted for Sol's re-check).
Item 3 facts: every shipped Simulation Authority returns a primary-root wake (SimEngine lib.rs:186-189; the SimAuthority double reads the primary only); only a hypothetical multi-root Simulation Authority reaches Sol's sequence. Decided — refuse rather than translate (the implementer's proposal, a primary-root `until` built from `now(primary)` at three round sites, is rejected as code for a case nothing in the tree produces): MA-29 states that in the Simulation class `next_wakeup` returns an instant on the primary root, and the coordinator fails the Run (KC-30, naming MA-29) when it returns another root, at the one place every round reads it. A test with a wrapping Authority that returns a secondary-root point: the Run fails with that reason (not with the Executor's NX-11 error); a row removes the check. A future multi-root Simulation Authority is a design question then, listed in the freeze's lift-without-major list if it fits.

## Re-check (recheck-opus.md PASS 5 minors 4 notes; recheck-terra.md FAIL 3 majors 2 minors) — dispositions (orchestrator, 2026-12-05)
1. T-M1 (a callback past its `frozen` check when the freeze begins still calls the consumer): text, not code. In Simulation a wake fires inside the Authority's advance on the control thread, which does not run while step 1 runs except when RS-8a abandoned a step; closing it would mean holding a lock across consumer code (KC-24a forbids). KC-24b says: a consumer callback that fires after the freeze is inert; one already past its check when an abandoned step's freeze begins may complete. Recorded as the Ceiling's second window.
2. T-M2 = O-N1 (a `cancel` that panics leaves the wake pending, yet `wakes_cancelled` is set): ADOPTED. `wakes_cancelled` is set only when every consumer-wake cancel returned without a panic; otherwise the drain makes one round at the current instant. Test with a panicking cancel; row.
3. T-M3 = O-m2 (the FakeDevice hold is computed before the helper joins the clock): ADOPTED. Join the manual clock as a participant before the Run advances (or compute the hold after `drive()`, while the clock is stopped) and hold at an absolute sample.
4. T-minor (instant comparison: both directions can overflow): ADOPTED. Compare same-root instants exactly without converting into either domain's tick range (widened arithmetic on the root), and a test with the two-origin example; NX-11's promise holds.
5. T-minor (the current-instant fallback can deliver a tail already published): text — KC-24b says the fallback round delivers what is already at the current instant and nothing later.
6. O-m1: `read_wakeup` uses `shared.primary`, not `shared.time.primary_root()`.
7. O-m3: spec 14 NX-11/NX-12 Test lines and the FakeDevice test's description brought up to date; the "beyond the last tick" refusal stated.
8. O-m4: a small unit test each for the manual and the UHD Authority's drop-after-release (no rows needed if the test kills the reorder by inspection; add rows if cheap).
9. O-m5: remove the assertion that cannot fail.
10. O-N4: TM-16b points to MA-29's Simulation restriction; the freeze's lift-without-major list gains "a Simulation Authority's wakeup on a non-primary root".
11. T-note (SimEngine deadlock test's 10 s real-time bound): if PC59 is killed only by the watchdog, declare it `"kill": "bound"` with the test's marker; else leave.
No further re-check after this round unless a fix touches a lifecycle beyond these items (minor-only and text items; item 2 and 3 are small and pinned by their failing-first tests).

<!-- from orchestrator-notes.md -->

# Stage C — orchestrator's answers to the test plan's open questions (2026-12-05, decided by the orchestrator)
- Q1 late update: accepted as recommended — an update sits at its instant (UC-4 literally); lookups made after receipt see it for t at or after its instant; lookups already made are unchanged (no re-run of a processed step). Not a new user-visible meaning: UC-4/UC-5 already define it.
- Q2: NX-10's measured interval covers the component's whole turn, `on_timer` included.
- Q3: an Action to a stopped component is dropped without error in stage C; stage C′ (F-1) makes it counted with an event.
- Q4: a timer already due fires in the step that reads it.
- Q5 (applying counts as progress), Q6 (no pruning; KL ceiling), Q9 (no value schema check at the Executor; the Kernel's admission is the check), Q12 (unrelated clock domain fails the step), Q13 (a stopped component's input links keep their policy): accepted as recommended.
- Q8: the one-line `step` signature edit in crates/ezsdr-acceptance/tests/reactive.rs is accepted; stage C lands after #74 and rebases (trivial conflict).
- ping_pong's `cold` responder keys become fixed (no class) in C-2: accepted.
- Q14 (Simulation `until` vs `now`): settled by the first failing-first test, as planned.

# Sol's test-plan review (sol-plan-review.md, second Codex account): all six majors and all minors adopted (decided by the orchestrator)
- M1 C11: extend carrier capture/stop past the second exchange; compare `requested_target.unwrap_or(target)` in one clock domain; place the update inside a known receive block before its PING onset so block-first-sample lookup differs from lookup at `until`.
- M2 timers on the data thread: one trace of eligible passes and callbacks with thread identity; test both `until == at` and a pass that jumps over `at` (fires on the first eligible pass, not later); give the FakeDevice burst the carrier's slack and remove or filter the carrier's own PING/PONG traffic.
- M3 C7: after Stop, a later Action adds no wake; advance the manual Authority through the original wake; no callback or step reaches the component; PC22 gets a direct timer-state assertion or is dropped as equivalent.
- M4 acknowledgement before application (MA-14b): a test receiver asserts at the Executor's next `recv()` that the previous Action was already applied; do not rely on `wait_finished` ordering against the first data pass.
- M5 C10: record ordered Actions and returned ids at the submit/dispatch boundary (test instrumentation), include a same-instant pair, keep the Manifest comparison.
- M6 sub-steps: each sub-step leaves the workspace green — the `step` signature migration and the responder descriptor change (cold → fixed) go into C-1 with the ABI.
- Minors: C6 deadline off other wake instants, assert `(at, until)` directly; C8's timing (refused by the first step that reads it) and reason (`KC-30: <fragment>:` … `NX-7`); the mutation claims (C5 make-without-prepare, C2 vs PC08, C9's apply-only assertion as killer of PC25, device-paced C6 equality for PC11); state that `on_timer` inherits MA-20's bounds.
Then one re-check (Terra alone, plan text).

# Terra's plan re-check (terra-recheck.md): adopted into the implementation brief (decided by the orchestrator; no further plan re-check, AGENTS §9 step 3)
- M1/N1: no capture-only fallback. Keep a measured block boundary; if `BlockLog` cannot be wired, find another direct observation of the responder's block boundary, else stop and report.
- New major (control-thread delay): device-paced timer and Stop oracles judge from actual receipt and application order (record the Action's receipt in the trace; "first eligible pass" = first pass with until ≥ at after receipt), not from a 40 ms margin on the start batch.
- M4/N4 wording: `recv()` acknowledges the previously taken Actions; the checking receiver tests that the Executor applied them before that call. Fix the plan's explanation.
- N2: the waveform-length filter is fine provided the retained PING's length differs from the Beacon's. N3: the observed-block precondition stays.

## C-4 plan (section 11) — orchestrator's decision on the device-paced premise (2026-12-05)
The note's "a late consumer booking is cancelled at once" holds in Simulation only. Decided: device-paced, closed list → no cancel (KC-46a, no Provider-stop overlap; the paced drain is one round and does not move time), the wake stays scheduled; in BOTH classes the wrapper wraps the consumer's callback so that it does nothing once step 1 has run (a consumer-supplied callback never runs after the freeze, whatever the Authority does with it). n135-note.md is amended accordingly.

## C-4 plan — Terra's check (c4-plan-terra.md, 4 majors) and the re-decision (orchestrator, 2026-12-05)
Terra's majors are all races of the device-paced class (callback after the early or final freeze, consumer cancel overlapping a Provider stop, publication across the early freeze) plus the list's bound. #135 exists only in the Simulation class: there the drain moves Run time; device-paced's step-3 drain is one round at the current instant, and consumer wakes drive no data-thread pass. Re-decided, simpler: **the wrapper is given to Executors and Sinks of Simulation Runs only**; device-paced Runs keep the raw Authority (no behaviour change there; a consumer callback firing after a paced stop is pre-existing, outside #135, and the native Executor's callbacks are no-ops). In Simulation every Module call, the freeze and the drain run on the control thread (no data thread, KC-46), so Terra's cross-thread races do not arise; RS-8a's abandoned workers act after step 2 has returned or been abandoned and are the only exception the plan must state.
- Bound (T-M4): exact — the wrapper's callback removes its own entry when it fires (the list keyed by a wrapper id; the entry's lock is not held while the consumer's callback runs, MA-29 re-entry allowed); list size = pending consumer wakes. Test: book 100, let all fire, list empty; plus a callback that books from inside its callback (T-minor).
- Cancel (T-M2): the wrapper's `cancel` removes the entry and forwards to the Authority; a cancel of a handle the freeze already took returns the Authority's answer (false) — a double cancel is harmless (`TimeAuthority::cancel` returns bool); S7's "exactly one cancel" assertion is dropped.
- Late booking after step 1 (Simulation): cancelled at once, as decided. No inert-callback rule is needed in Simulation (nothing fires between the freeze's cancels and the drain except Provider wakes); the device-paced inert rule of the previous note is withdrawn with the paced wrapper.
- T-minor S3: assert the Provider's schedule/cancel records (Providers get the raw Authority) and that PC41 kills it.
The corrected section 11 is not re-checked before code (§9 step 3: the plan re-check is spent); failing-first tests and the C-4 sub-step review (Opus + Terra) take what remains.
