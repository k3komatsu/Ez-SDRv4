
<!-- from b1-dispositions.md -->

# B-1 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: b1-terra-review.md (T), b1-opus-review.md (O).

Adopted:
1. T-M1 = O-m1 (PB34/PB35 killed only by a 10 s bound): retarget both rows to `rs_34a_a_run_delivers_three_…` (prepare resolves both components; a view without members fails the Run at prepare), drop `"kill": "bound"`; keep PB35 only if it kills a distinct mutant, else delete it.
2. T-M2 (no cross-Island coordinator test): add a two-Island coordinator test (`a` on Island 0, `b` on Island 1) observing acceptance of each own component and refusal of `Component{0, b}`; add a mutation that hands each view the union of both Islands' members.
3. O-M1 + T-minor (spec text left false): MA-5 (an Executor's events carry `Component{island, component}` for its own placed components; the Executor builds that source from `ctx.source`), KC-8's second paragraph (`view_of_island` and what it admits), spec 04's `EventSource` type row, RS-31 (any placed component is admitted; rows only for budgeted components in device-paced classes).
4. O-M2 (hot payload in the Manifest): decided by the orchestrator, following RM-24's precedent and RS-32a's withdrawal (the Kernel does not decode hot payloads): the payload rule states the Manifest holds the 16-byte array of byte values; `from_payload` reads both the object and the array form; commit a hot-form schema `processor_deadline_miss_hot_payload.v1.json` (the array) beside the object schema, registered for `schema_freeze`. No drain change.
5. T-minor (test plan not updated in place): rewrite B3m, B7 and B8a's text in test-plan.md to the amended sequences (not only an appendix).
6. T-minor (TM-15 premature): B-1 keeps only what is true after B-1 (the event and its payload shape); the "an Executor reports a miss" sentence moves to B-2.
7. O-m2 (PB29 killed only by the 5 s cleanup deadline): assert the `held` record of the `step` entry right after `x:entered`.
8. O-m3 (B8b's "not stopped while held" is vacuous): drop it, or make it observe something after the advance; say which.
9. O-m5 (hook fires once per fragment): either fire once or name/document it as per-fragment; the test uses it consistently.
10. O-m6 (test-only branch in the production `connect_with`): move the explicit-Spec path out of the production function (a shared tail both call), re-anchoring J83/J139 if needed (same program).
11. O-m8: remove the stray doc comment (event.rs:1478).

Rejected:
- T-M3 (B8a can pass if the finishing thread is descheduled > 200 ms with the join removed): residual accepted. A negative observation needs a window; correct code never fails; the plan states the window bounds only how fast a regression is caught. No further seam.
- O-m7 (`from_hot`/`from_payload` public, used by tests only): kept public as RM-24's are; B-2/B-3 and other crates read the payload through them.

Process: O found the shared review target dir held a mutated kernel library (a debug copy built a mutant into it). The orchestrator deleted ~/.cache/cargo-target/Ez-SDRv4-review (no cargo running). A debug copy builds into its own target dir under /tmp and deletes it after.
Mechanisms: no code defect found; no mech label.

<!-- from b2-dispositions.md -->

# B-2 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: b2-terra-review.md (T, FAIL: 3 majors), b2-opus-review.md (O, PASS with minors).

Adopted:
1. T-M1 + O-m4 (B3t harness steps a fresh executor on one thread only): step the SAME prepared executor first on a thread named `ezsdr-data`, then on another thread (the finishing thread), each step over budget; assert one miss per step. Rename the test to what it shows; NX-10's Test line names it for "not keyed on the thread" and leaves "the orderly cleanup's last round included" to B-3's end-to-end test (named once B-3 writes it).
2. T-M2 (refused emit untested): a test sink that resolves the handle but refuses `emit`; a budgeted component over budget → `step` returns `ModuleErrorKind::Internal`; a mutation row that swallows the error. List it in NX-10's Test line.
3. T-M3 (MA-20 contradicts itself on stamps): decided: the prohibition stays unconditional — a step emits nothing stamped after `until`, in every class (NX-5, the trait doc agree). Remove the device-paced permission from MA-20. O-m5: MA-20's device-paced sentence says only "and returns within the host budget (KC-21a)".
4. O-m3 + T-minor: the budget rule is NX-10 everywhere — refusal and diagnostic texts, doc comments, test names (`nx_10_*`; `nx_09_*` only for the Simulation determinism tests), PB row names, B-1's comment at pipeline.rs:553. Update NX-10's Test line to the new test names.
5. O-m1: spec 14 §1 (line ~18: "Simulation class only", "budgets not part of it") and §7's coverage table / "Vision § covered" row include NX-10.
6. O-m6: NX-10 says the Run's primary root, not the Island's.
7. T-minor: N7's "or none" → the conversion-failure path marks every open artifact (ending.rs:452), as implemented.
8. O-note: Vision §22 (part 04, ~line 241) "once an Executor checks it" → true-now text.
9. O-note: the unreachable branch at lib.rs:322 — remove it if unreachable by construction (state why in the report), else test it.

Rejected / deferred:
- T-minor / O (PB10 dropped): accepted as justified — view and handle come from the same ctx in one slot; a view-mixing mutant is not a small edit; `nx_04_two_islands_each_emit_through_their_own_view` pins the scoping. Recorded here, no row.
- O-m2 (KL-24 false after B-2): handled at landing — B-3 drafts the KL text, the owner approves it, the landing commit updates KNOWN_LIMITATIONS.md (lane 1's file, after #74 lands).
- O-note PB45 killed by message wording: accepted (the view's refusal is the real guard, B-1's tests pin it).
- 32-sweep2/3.json: dated records, left as they are.
Mechanisms: no production-code defect; no mech label.

<!-- from b3-dispositions.md -->

# B-3 sub-step review — dispositions (decided by the orchestrator, 2026-12-05)
Sources: b3-opus-review.md (O, FAIL: 3 majors), b3-terra-review.md (T, FAIL: 5 majors). All majors are on the X310 side, its rehearsal, or a scheduling dependence; no production-code defect.

Adopted:
1. X310 detection (O-M1, T-M3, O-m2): do not predict levels from the attenuator. Measure the PING's power in the same capture; find the PONG onset with a short moving mean against a threshold relative to the measured PING power and the measured noise (noise window after the stream-start transient); return INCONCLUSIVE (a printed verdict, test fails with a clear "INCONCLUSIVE" message, checked before any timing assert) when the PING or the PONG is not resolvable. Loop loss on this wiring is 33.7–36.3 dB (plan/phase7/bench-results.md:92,118,315,515), not 30.
2. Same-boundary rehearsal (O-M2, T-M5): the X310 verdict (loopback-delay measurement, PONG onset, timing tolerance) becomes one function in `tests/reactor/mod.rs` used by both files. The default suite runs it on a FakeDevice with `loopback_delay_samples: 37` (`reactor::fake()`), and rehearses the tolerance boundary on synthetic captures at exactly the tolerance and one sample beyond (and the INCONCLUSIVE path). B1/B1b/B1c run on the delayed FakeDevice too (O verified the responder-offset mutant then fails all three); add that mutant as a row (responder.rs:152 in-block offset).
3. gate (O-M3): `plan/maintenance/tools/gate.py`'s hw-build and uhd-clippy steps also build/clippy `-p ezsdr-acceptance --features uhd --test hardware_reactor`.
4. Booked target (T-M1): B1 and B3m assert the PONG's booked `target` equals its requested target, with a turnaround long enough that the data thread's ordinary latency cannot move it. When the booking was moved (`SendAsapAndFlag` moved/flagged), the test fails with an `EZSDR-INFRA:` marker line naming load, so remote_mutate counts it as ERROR, not a kill, and a human sees it.
5. B3m scheduling (T-M2): make the mark deterministic: the slow component overruns only on steps whose `until` lies inside the capture's window (it reads `until`), the capture window is long, and the number of misses stays far below N. Then the stamp is inside the capture by construction. Fix the `Slow` docstring's reason (O-m6).
6. Bench item and sweep (T-M4, O-m1, T-minor): turnaround and trial count from environment variables (`EZSDR_B10_TURNAROUND_US`, `EZSDR_B10_TRIALS`; the device stays `EZSDR_UHD_ARGS`); capture and stop derived from the turnaround; the clean-run asserts apply to the default turnaround only, other sweep values record on-time / moved / dropped per trial; always print measured PING/PONG power, onset, delay and the event counters; ≥ 10 trials per value; the bench `hw` wrapper passes the variables (`-e`); no constant edits per run. Rewrite b10-bench.md to match (no "drops" claim under send_asap_and_flag).
7. NX-8's "Checked by" line (O-m3, T-minor): rewrite unambiguously; say what the counting test counts (the two added components, not the responder).
8. KL draft (O-m4, T-minor): omitted events are still reacted to but leave no mark (KC-31) — say exactly that; name the test behind "found in B-3"; link overflow shows as gaps (link drops / GAP_BEFORE), `RX_OVERFLOW` only for device-side loss; a step that fails is not a miss (NX-10). The KL number is assigned at landing, after lane 1's KNOWN_LIMITATIONS changes.
9. O-m5: add a row for B10-P's origin case (`now.max(origin.saturating_sub(lead))` → `now`, timeline.rs:335).

Rejected: none. Confirm PB29b's remote outcome was `killed`, not ERROR.

<!-- from sol-dispositions.md -->

# Sol's code review of stage B (sol-code-review.md, Sol 6.2 on the second Codex account) — dispositions (decided by the orchestrator, 2026-12-05)

Adopted (all four majors, all three minors):
1. S-M1 → issue #134 (pre-existing; exposed by B). The data thread's end becomes one explicit state in `Shared` (e.g. running / joined, with a condvar or equivalent), set only after `join` returns; `stop_data_thread` never infers "joined" from an empty handle slot. Every RS-6 step-3 path that touches an instance the data thread steps waits for "joined" within its own deadline, or fails (KC-39-style error, no call on the instance) when it is not reached. Test: extend B8 — hold the Executor's step past step 3's deadline so the first worker is abandoned; assert the Sink is never stepped after its stop and never stopped while the data thread runs; after release, observe the outcome (failures recorded, no step after stop). Mutation row: the empty-slot early return treated as joined. Record the mechanism in the report (which ledger mechanism fits, or none).
2. S-M2 (FakeDevice masking erases an out-of-tolerance PONG edge): the rehearsal must not overwrite samples near the expected edge. Remove the FakeDevice's deterministic ramp exactly if it is a known function (preferred), otherwise mask only outside a margin wider than the tolerance plus the moving-mean length on both sides of each expected edge. Run the full measurement path (`measure`) at the tolerance boundary (exactly at and one sample beyond) on captures that include the masking step.
3. S-M3 (X310 verdict passes on a single strong sample): require sustained PONG energy (the moving mean over a window of the PONG's length stays above the threshold for most of the PONG, the fraction stated) before judging timing; and assert the booked/requested PONG target equals the received PING onset + turnaround exactly (from the records), separately from the RF tolerance.
4. S-M4 (host starvation fails correct code): when the observed step instants show the data thread got no pass between the PING's arrival and the dispatch freeze (B1), or no step inside B3m's spin window, the test prints an `EZSDR-INFRA:` marker and fails as infrastructure, not as a regression; a responder that ran passes and still did not answer fails normally. No wall-clock verdict.
5. S-minor: a PING below threshold returns INCONCLUSIVE (no panic in `received_onset`); test it through `measure`.
6. S-minor: the bench wrapper in b10-bench.md preserves cargo's exit status (as plan/phase8/bench.md's `hw` wrapper does).
7. S-minor: KL draft — `ezsdr.run(spec, …)` needs a server that registers the named native implementation; marks come only from delivered bodies, and the hot ring can drop a miss before the row's allowance (the counter still counts it).

Order: item 1 first (Kernel, implementer of B-1), then items 2–7 (acceptance, implementer of B-3). After the fixes, an Opus + Terra re-check of the fixed sequences (§9 step 8, risky step).

<!-- from recheck-dispositions.md -->

# Re-check after Sol's fix round — dispositions (decided by the orchestrator, 2026-12-05)
Sources: recheck-opus.md (O: Sol items closed, new major N1), recheck-terra.md (T: M2 and M4 not closed, two majors on the starvation probe).

Kernel (implementer of B-1):
K1. O-N1 (adopted): the abandoned step-3 worker, once its join returns, becomes the drain owner and runs a final round after `finish()` returned the Manifest (observed by Opus). Check `closing` before the device-paced round in `drain_cleanup` (stepping.rs:384-399) and return without touching any instance; confirm the abort path (the late worker must not stop its consumer after the Manifest) is covered by the same check (`DrainAndStopConsumers` returns when drain owner and closing) or add it. Test: in `kc_46c_…`, after the Manifest, open the hold and assert no consumer is stepped or stopped off the data thread afterwards (the existing "no step after stop" loop is vacuous when no stop happens). Mutation row for the check. One RS-6 sentence.
K2. O-m4: RS-6's step-3 text says only consumer fragments fail; the failure text and the test name must not cite KC-46c (spec 06's dropped-handle rule) — cite RS-6/KC-46 instead, re-anchoring any row.
K3. O-m5: the stale comment at ending.rs:36.

Acceptance (implementer of B-3):
A1. Starvation probes (T majors 1 and 2, O-m3): decided: remove the ad-hoc `EZSDR-INFRA:` probes from B1/B1b/B1c/B3m. They classify the absence of a prerequisite as infrastructure, which can turn a regression into ERROR (an Executor never stepped, blocks never reaching the responder), and they still miss cleanup-pass and pre-freeze sampling cases. Instead: the tests stay on note 51's run wrapper (`tests/common/run.rs`, its real-time bounds and markers), and their margins are widened so that correct code fails only if the data thread is starved for ≥ 100 ms (turnaround, Stop and B3m's window chosen accordingly; state the margin in each test's doc comment). This is the same residual every FakeDevice end-to-end test in uhd.rs carries.
A2. T-M2 + O-m1 (adopted): the masking path must be exercised with a PONG actually shifted relative to its booked echo: build captures = the FakeDevice's ramp model + the PING/PONG echoes with the PONG at −5, −4, +4, +5 samples from its booked echo, run them through the masking step and `measure`, assert on-target at ±4 and not at ±5. Restoring the old echo-window mask must fail it (add that mutation as a row if it can be anchored small, else state why not).
A3. O-m2: a mutation row on the sustained-energy gate (e.g. the 80 % fraction to 0).
A4. T (M3 suggestion): a wrong-target case through the hardware verdict's exact-target check (requested target one sample off → fails).
A5. O-m6: KL-53 tells users what they see: a step held past the cleanup deadline leaves Sinks unstopped and their captures missing from the Manifest (RS-6 step 3 failures); add the kc_46c test to its evidence.
A6. O-m7: the comment at uhd_reactor.rs:161.
Order: K1–K3 first, then A1–A6. Then one more Opus + Terra re-check of K1 and A1–A2 only.

<!-- from recheck2-dispositions.md -->

# Second re-check — dispositions (decided by the orchestrator, 2026-12-05). Last review round before the gate; these fixes are verified by their tests and rows, and by the gate (no further re-check).
Kernel (implementer of B-1):
R1. (O-M1, T-1, major) Restore `kg_02_a_detached_lease_expires_after_a_gated_pass_with_no_handle_call` unchanged beside the new RS-6 test (it was deleted in fix round 2); `gated_session`'s `host` parameter is used again.
R2. (T, K1 abort) Add the abort-mode variant of `rs_6_a_join_the_cleanup_abandoned_…` (same sequence with an abort end; assert no consumer step/stop/cleanup after the Manifest). Parametrise rather than copy.
R3. (O-m1) RS-6 (design/04-run-and-session.md:146): state what the code does — once `closing` is set (from step 4 on), a late step-3 worker returns without touching any instance, with its own failure text.
Acceptance (implementer of B-3):
R4. (T, A1) Remove the remaining `EZSDR-INFRA` classification of a moved PONG booking (reactor/mod.rs:225): with 120 ms of slack a moved booking is a failure, not infrastructure.
R5. (T, A2) Run the shifted-PONG captures (−5, −4, +4, +5) through `measure` as well (synthetic records for the booking and delay), not only `analyse`.
R6. (O-m2, T-2) KL-53: after the Manifest the late worker never stops or cleans the consumers, even when the held step returns, and the data thread may step a Sink once more; the 15 ms → the current 110 ms window (or drop the figure); evidence lists the restored kg_02 test and the RS-6 tests.

<!-- from orchestrator-notes.md -->

# Orchestrator's answers to the test plan's open questions (2026-12-05, decided by the orchestrator)
1. B7 pays a real 5 s like kg_04: accepted. The component blocks until the test releases it, so the verdict (KC-21a abort) does not depend on load; no testing-only override of the host budget in production code.
2. EventSource is embedded in schemas/server/reply_frame.v1.json (and action, dispatched, event, manifest): stage B regenerates them, so stage B lands after #74 and regenerates on its rebase.
3. Counter rows for Component sources: device-paced classes only, one per component that declares a budget. Accepted.
4. B10's rehearsal books TURNAROUND_NS (with margin) and 1 ms (always late) on the FakeDevice instead of the lead boundary itself: accepted.
5. MA-20 (Fable must-have 3: "consume every input at or before until" applies to stepped classes; in device-paced classes input may stay in the link under its policy; step must return within the host budget) goes into stage B's spec text.
6. Whether ping_pong with one radio named twice passes validate: the implementer confirms it first (a failing-first check), and the plan adapts.

# Dispositions of Sol's test-plan review (sol-plan-review.md), decided by the orchestrator 2026-12-05
All six majors and all minors adopted. Mechanism: none of them is a code defect (test plan), so no mech label.
- M1 (B7 unreachable through connect/Spec Run): adopted. B7 becomes an in-crate test in ezsdr-kernel (a `#[cfg(test)]` Session fixture that places the blocking component; stage C′ makes the public path). Release the blocked step only after dispatch has frozen; let `submit` return first (exercises cleanup abandonment). Assert `Failed{run}` with KC-21a's reason, the abort mode, and the queued Action id in `termination.undelivered`. The real 5 s stays (verdict only).
- M2 (B1 ends Stopped{client}): adopted. Add a scheduled Run `Stop` after PONG and the capture; assert `Completed`.
- M3 (lead boundary): adopted. Rehearse the Provider-receipt boundary (UHD `DropAndFlag`, device lead + TX origin) with a controlled receipt time on the FakeDevice, both sides, and check the short case's PONG-specific `TIME_ERROR` drop. Drop the plan-time 5 ms citation for this boundary. B10 on the X310: the requested PONG target is computed from the received PING onset; the comparison of received PONG energy accounts for the loopback delay (measured in the test, not assumed). This replaces my answer 4 above.
- M4 (B8 race and thread ownership): adopted. Force freeze/join entry before the release (a probe point, test-only, as existing `start_probe` points); record thread ids of the native component and the Sink during RUN and of the orderly tail after the join. Add detached lease expiry while a pass is gated: advance the lease clock while held, release, observe the Provider stop before any handle call.
- M5 (B3 stamp): adopted, stamp decided: the miss is stamped at the step's `until` (the device time the pass gave the step) in the Island's primary root, not in host.monotonic, so KC-42's exact conversion marks only captures open at that device time. If a device-paced step has no device-time `until` in the code, stop and report before choosing another stamp. B3 adds a miss before a capture opens (capture not marked) and one inside (marked), pins the stamp's value and domain, and drives the Run to a later milestone (a booked burst or Completed).
- M6 (B6 counts): adopted. Deterministic elapsed (manual clock), exactly 8 overruns for A and 1 for B with N = 3: A 3 delivered, 5 omitted, exactly one EVENTS_OMITTED for A's row, B's body delivered. The direct DeliveryBound case moves to a kernel unit test (crate-private).
- Minor PB05: seed a nonzero manual clock. B2: count Executor clock reads; compare a budgeted Simulation run with an unbudgeted baseline (document identity normalised). Check PB06's anchor against prepare.
- Minor B9 (Q4): decided: refusal. A view for Island A admits `Component{A, c}` only when c is placed in A (the view gets the Island's component set when the collector mints it); otherwise `EventSourceOutsideRoot`. B9 tests both an island mismatch and a non-member component. If this needs more than a small set in the view, report the cost before coding it.
- Minor lock probe: the Authority records `lock_record::held()` on the native Executor's host-time reads (KC-24a permits the Module slot lock). Cleanup tail: decided: every step in a device-paced class is measured, the orderly cleanup-tail step included (no new state to tell them apart); a test pins that a slow tail step emits one miss.
- Note: add `schemas/action.v1.json` to the plan's schema list.
- Q5 (rig::assemble_on): replace the executor by hand as reactive.rs does; no rig.rs change. Q6: superseded by M3. Q7: MA-20 is in stage B (answer 5). Q8: confirm first, as answer 6. Q9: superseded by M4.

# Answers to revision 2's open questions (decided by the orchestrator 2026-12-05)
1. Fixture seam: accepted. B7/B8 stay in `tests/` with a `testing`-feature `connect_explicit` beside `start_probe` (test-only, not public API).
2. `ExecutionClass::device_paced()`: accepted. The copy in ezsdr-radio-uhd provider/mod.rs stays this stage (lane 1 overlap); it goes to the Phase 8-end code review list.
3. B2's normalised fields, the ping_pong validate check and PB25's possible duplicate: the implementer settles them in code; a duplicate row is dropped.
Plan re-check: one round, Terra alone (text-only fix of a plan, AGENTS §9 step 3 "at most once").

# Terra's plan re-check (terra-plan-recheck.md): M1, M4, M5 not closed + PB24 anchor; all adopted into brief-impl.md (decided by the orchestrator). Verified M1 myself: stop_data_thread joins unconditionally (paced.rs:46-56), so submit cannot return while the step is held. No further plan re-check (AGENTS §9 step 3: once); the rest goes to failing-first tests and the B-1 sub-step review.
Sub-steps: B-1 Kernel, B-2 exec-native, B-3 acceptance/UHD; one local commit each on work/p10.

# Owner 2026-12-05: KL direction approved ("ok") — KL-24 rewrite and the new data-thread KL as summarised to the owner; wording tightened at landing without changing content.
