# #141 step 2 — briefs (orchestrator, 2026-12-08)

---

## s2-brief

# #141 step 2: a capture Sink's step takes a bounded number of blocks (lane 1, main tree; 2026-12-08)
Decided by the orchestrator (internal design; no user-visible meaning changes: what a capture records is unchanged, only which Sink loses blocks under overload). Context: analysis.md §2–§3 (this directory). Risk: **risky** (it changes how a queue is consumed and the work per data-thread pass): this launch writes the **test plan only**, no code. Sol reviews the plan before any code.

Goal. In a device-paced class (HardwareInLoop, Hardware: `PrepareContext.class`), `CaptureSink::step` (crates/ezsdr-sink-capture/src/lib.rs:520-536) receives at most N blocks from its link per step (Actions first, as now); in Simulation it still receives every queued block (MA-20: a stepped class consumes every input at or before `until`). The data thread re-passes at once while any instance progressed (crates/ezsdr-kernel/src/coordinator/paced.rs:73-97), so a Sink with input left is stepped again next pass, after the other instances. N is a private constant (propose a value from analysis.md §3 and the link capacity 64; justify it), not a profile key.

Sequences that matter (each with its expected result; verify each premise in code and mark VERIFIED/INFERRED with path:line):
S1. Device-paced, a link holding K > N blocks, no overload: pass 1 takes N, reports progressed; the next passes take the rest; the capture's bytes, continuity and hash equal those of an unbounded drain (no block lost, none reordered).
S2. Simulation: one step takes every queued block (unchanged), whatever K.
S3. Two Sinks both over budget (each block costs more than the block interval): blocks of both captures are recorded in overlapping spans; each link's drops are shared, not one starved for the other's whole capture (the #141 symptom). Must be testable without wall clock (MA-20 and mech:wall-clock-test-oracle: no timing assertions; e.g. a fake link pre-filled, or a step-count argument).
S4. Actions: a request or Stop Action arriving while the link has a backlog is handled at the next step, before blocks, as now; a Stop for the Sink finishes the capture with the blocks received so far (as now) — say what changes for blocks still queued at that moment versus today's unbounded drain, and whether that is acceptable or must be drained first.
S5. The Run's end: what consumes the link's remaining blocks after the data thread stops (the orderly cleanup's final step of every Sink, RS-6 step 3 / KC-46; find where it is) — today one step drains everything; with the bound, blocks left in the link at the end must still be recorded exactly as today (the capture's end and continuity unchanged), or the plan states which rule keeps that true (e.g. the final step drains everything, or stop drains first).
S6. A memory capture whose `n` is reached inside a batch, a capture whose `at` lies inside a batch, a capture finishing and the next request starting inside the same step: unchanged results.
S7. `progressed` is true when the step received a block or handled an Action, false otherwise (MA-20); a Sink with input left never parks the data thread (`park_timeout` only when no instance progressed).
S8. KC-21a's host budget: an Action submitted while a Sink is over budget is now handled within one bounded step plus a pass, not after the whole capture (analysis.md §2 risk).

Spec text the change makes false, to amend with the code: HD-11 ("then receives every queued block"), KC-46's stale example (design/06:446, "a capture Sink hashing a finished file"), and anything else the plan finds (grep HD-11 citations).

Deliverable: ~/.cache/ezsdr-fixes/2026-12-08-n141/s2-test-plan.md: for each sequence, the test (name, file, Simulation/FakeDevice/unit level), what it asserts, how the assertion observes the behaviour, and the wrong behaviour that would fail it; the mutation rows planned (Rust token anchors, killers); the premises with VERIFIED/INFERRED and path:line; open questions for the orchestrator. Read AGENTS.md §9 (test plan, maintainability) and the bench rules for later measurement (not part of this step). Rules: read-only in /home/komatsu/local_work/Ez-SDRv4; do not touch ~/local_work/Ez-SDRv4-p10; no build needed (you may build/test read-only through rdev to check a premise); write only the plan file.

---

## s2-plan-rev-brief

# #141 step 2 — test plan revision 2
Revise s2-test-plan.md per s2-plan-dispositions.md and every major and minor of s2-sol.md (Sol's minimal sequences become tests or test steps; correct the VERIFIED premises; fix fixtures; tighten the mutation table: K = N+1, a new row for the receive loop, a row for the capacity-scaled bound killed by the RS-6 test, drop M8 if prepare assigns unconditionally). Add the capacity-scaled bound N = max(16, ceil(capacity/512)) as a pure function with its own unit test (boundaries 0..=8192 → 16, 8193 → 17, a large capacity), and show the round arithmetic against `step_until_quiescent`'s cap (path:line). Mark every change with "(rev 2: Sol …)". Same rules as s2-brief.md (plan only, no code; write only the plan file; if the harness refuses the write, return the full plan as your final message).

---

## s2-code-brief

# #141 step 2 — code (lane 1, main tree; 2026-12-08)
Implement s2-test-plan.md revision 2 (final; re-checked by Opus: ready for code), with the re-check's minors (recorded at the end of s2-plan-dispositions.md) applied:
1. S5c orderly leg: the capture is the output's own `sink.capture_samples` parameter (queued at prepare), not an Action; or the gate lets Action-only steps through.
2. GatedSink: gate only the data thread (`ezsdr-data`, paced.rs:49), not "the control thread" (the cleanup round runs on a perform worker).
3. Abort leg: closing the gate waits for a delegated step already running (a mutex around the delegated call, taken on close), so the prefix is exact.
4. HD-11's Changes row says the bound grows with the feed capacity: a Sink with a large capacity takes more per step (N ≥ 64 from 32 768), so the guarantee against starving another Sink holds for capacities up to 8 192; no "never its whole content" claim. Plan's "Why 16" text matches.
5. P8 premise graded INFERRED for an abandoned Provider stop (RS-8a) that keeps publishing; say it in the plan, no test.
6. Citations: SinkFeed.capacity spec.rs:704; HD-17a1 for eviction; P6 VERIFIED (RS-6 step 2 before step 3's join, run.rs:449-458, stepping.rs:383).
7. HD-11 must stay within rules.py's line limit: move its test list to an indented `*Test:*` line; rationale to design/10's Changes table (DA-1). Also KC-46's stale example (design/06:446).
8. Rows: M10 with enough context to match once (`link.take_drop_carry()` appears twice); a row for `max` → `min`; every row with `filter`s.
9. S8: make R an invalid request so its rejection by ActionId is observable, or say the sweep log is the observation.
Rules: work only in /home/komatsu/local_work/Ez-SDRv4 (main): crates/ezsdr-sink-capture (src, tests), design/10 and design/06's sentence, plan/maintenance/tools/mutations.json; Kernel code unchanged (if a test double for S5c needs a kernel `testing` export that does not exist, stop and report instead of adding one). Do not touch ~/local_work/Ez-SDRv4-p10. No commit; never run mutate.py/remote_mutate.py or apply a mutant to the tree (check killers by reasoning or in a copy under /tmp); no wall-clock assertions (tests whose verdict can depend on threads run 20 times); `cargo fmt --all`; `cargo test -p ezsdr-sink-capture`, clippy, the workspace once (rdev is fine); `rules.py --base 049ad333`. Self-review waived (decided by the orchestrator: the plan had Sol + an Opus re-check; Opus and Neon review the code, then Sol at the step's end). Report to s2-report.md (deviations from the plan, rows and killers, test results), then stop.

---

## s2fix-brief

# #141 step 2 — code fix round (2026-12-08; decided by the orchestrator)
Reviews: s2-sol-code.md (FAIL: M1; minors 2–6; notes), s2-neon-code.md (FAIL: M1; m1–m5). Full lists before review: 4701/4702 (G09 known). Same rules as s2-code-brief.md.

Majors
1. **Neon M1 (adopted): a targeted Stop strips the DropCarry of blocks it leaves queued.** `handle_action`'s targeted Stop takes the link's carry (`take_drop_carry`, which clears the tail and every queued block's carry, link-host/src/lib.rs:131-139) and then the bounded loop leaves blocks whose carries are gone for the next capture. Rule: in the step that handles a targeted Stop, the Sink receives and discards every queued block (as before the bound; finite: at most the capacity, the link's producer is not blocked), so no stripped block survives into a later capture. Test first (failing on the current code): Neon's sequence (DropNewest, capacity 64, 65th block dropped into the tail with GAP_BEFORE|RESTARTED lost 50, a later accepted block carrying it, targeted Stop, then capture C spanning the drop): C's map records the gap as OverflowRestart, lost 50, link_dropped 1. Mechanism: mech:pending-provenance-collapsed (a carry not handed over on every path) — say so in the report.
2. **Sol M1 (not fixed, recorded): an Executor that keeps publishing in the cleaning rounds.** The bounded Sink lags the last publication by at most ceil(C/N) rounds (4 at capacity 64), so a component that already needs within that many rounds of STEP_ROUND_CAP reaches STEP_LIVELOCK where it did not. Decided by the orchestrator: accepted, not fixed — such a component is one input away from the same failure today (one round per input), and every shipped component drains its input in one step; a Kernel signal for "cleaning round" (a thread-local or a step argument) would add a Kernel concept for this edge. HD-11's Changes row states it, with the 513-round figure qualified as "a fixed backlog (no publication after the join)"; the plan's P8/S5 text says the same. No test beyond the existing S5b round counts.

Minors (all adopted unless noted)
3. Sol 2: HD-11's Changes row drops the host-time and anti-starvation guarantees (a synchronous file write during the 16 receives can still let another 64-block link evict); KC-46/KC-46b wording on latency ("the pass runs all steps serially before reacting") if the step made it false; HD-11 names Simulation for the stepped contract and says RealtimeEmulation is not in v4.0 (KC-2) (= Neon m5.1).
4. Sol 3 + Neon m2: S6 puts a nonzero carry on block 17 while a capture is open (assert its link_dropped); a capture that finishes inside the last budgeted block and the next starting inside it (e.g. 1 550 + 300); the memory case takes and compares the stored bytes.
5. Sol 4: S5c's orderly leg reads the file and compares the whole continuity record and checks every receive happened before `Sink::stop` (count the receives off the data thread: cleaned == backlog, Neon m5.4); the abort leg injects a carry and checks the exact prefix bytes and the trailing carry.
6. Sol 5: S8 records Action receives and event emissions in one ordered log, so handling before acknowledgement is observed.
7. Sol 6: S3's hooks do not leak (clear them or use Weak); restore the plan's 25 % minimum.
8. Sol note + Neon m3: S9 asserts `Peek::Evicted` for the loser (and the unbounded leg's), not a boolean.
9. Neon m4: S5a's `fits` predicate counts the quiet round (`+ 1`, ≤ 513 total).
10. Neon m5.2–5.4: a Changes row in design/06 for KC-46's edit; design/10 §7's rows name `tests/rs6_drain.rs` for its two tests; `TempDir`-style cleanup in rs6_drain.
11. Neon m1 (the #[path] include of the Kernel's tests/support): kept (Sol: acceptable, precedent `crates/ezsdr-acceptance/tests/parity.rs:42`); narrow it to the modules the test uses if that is a `#[path]` per module, else leave a one-line comment naming the dependency.
Rows: a row for item 1 (the Stop's full discard dropped → bounded) killed by the new test; re-anchor any row the edits move. Run the sink-capture tests (rs6_drain and hd_11_* 20 runs), clippy, `cargo fmt --all`, `rules.py --base 049ad333`. Append "Fix round" to s2-report.md, then stop.

---

## s2fix2-brief

# #141 step 2 — fix round 2 (2026-12-08; decided by the orchestrator)
Re-checks: Opus (in s2fix-opus.md) FAIL, Neon (s2fix-neon.md) FAIL, on the same path; fix rows 132/132. Same rules as s2-code-brief.md.
1. **Opus M1′ = Neon M1 + Neon M2.** Delete `drain_all`. In `handle_action`'s targeted-Stop arm, right after `take_drop_carry()`, receive and discard queued blocks until the link is empty or `capacity` blocks have been discarded (the feed capacity the Sink read at prepare; at the take at most `capacity` blocks are queued, later ones carry post-Stop carries). So a request handled in the same step after the Stop, or in a later step, never records a block whose carry the Stop took, and the Stop's step is bounded by the capacity even under a live producer. Decided by the orchestrator: a request after a targeted Stop records no block queued before the Stop, in the same step as in a later one (before this round the same-step case recorded them with stripped carries: wrong gap causes); listed for the owner at landing. Tests (failing first on the current code): Opus's `[Stop, request C]` same-step sequence (C records no pre-Stop block; its map has no false LinkDrop; A has OverflowRestart lost 50 link_dropped 1), in Hardware and in Simulation; Neon M2's live-producer sequence (the Stop step discards at most `capacity` and returns). Retarget rows N141S2-18/-19 to the new loop (e.g. the cap dropped, the discard dropped), killers named.
2. Neon m1 = Opus minor 2: S6's carry on the first receive of step 2 (index 16).
3. Neon m2 + Opus nit: HD-11's Changes row drops "returns within the host budget" and "holds for capacities up to 8 192"; defines N; the Sink lags the last publication by at most ceil(C/N) − 1 rounds (3 at capacity 64); design/06's Changes row and KC-46 example say the Stop's step discards its queue (bounded by the capacity), and the example reads as a slow step.
4. Neon m4: S9 asserts `(1, 1)` artifacts and the announcements; N141S2-18's name says what the mutant does.
Run sink-capture tests (the new ones and hd_11_* 20 runs), clippy, `cargo fmt --all`, `rules.py --base 049ad333`. Append "Fix round 2" to s2-report.md, then stop.
