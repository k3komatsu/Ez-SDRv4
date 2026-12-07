# Brief — Phase 10 stage C: the native Executor applies Actions to its components

Lane 2. Worktree `~/local_work/Ez-SDRv4-p10`, branch `work/p10`, HEAD 1915b8b9 (stage B done, not yet landed: it lands after lane 1's #74). Stage C builds on B in the same branch. Implementer: Claude Sonnet subagent. Never touch `~/local_work/Ez-SDRv4` or any other checkout; no commit, push, rebase or branch switch.

**Risky step** (AGENTS §9 step 1: a queue, a lifecycle, timer deadlines). So: **(1) this run writes the test plan only, then stops and reports**; Sol reviews it; the orchestrator adjudicates; (2) then implementation in sub-steps. Write no production code and no tests now.

Read first: AGENTS.md (§2, §6, §7, §9 incl. Maintainability); `plan/phase10/00-overview.md`; `plan/phase10/01-design.md` Q2, §5.4, §5.5, §6, §9 (O6), §10; `plan/phase10/reviews/fable-design.md` (must-haves, test sequences 1 and 11); `design/14-native-executor.md` (NX-1…NX-10, N1…N7); `design/05-module-api.md` (MA-14, MA-14a, MA-20, MA-24, MA-30); `design/03-update-classes.md` or wherever UC-1…UC-6 live; `design/01-time-model.md` TM-16c; `design/06-kernel-coordinator.md` (KC-24, KC-30, KC-36); `crates/ezsdr-exec-native/src/lib.rs`; `crates/ezsdr-acceptance/src/responder.rs`; the Phase 5 records `plan/phase5/00-overview.md` §2, §7. Stage B's records (`~/.cache/ezsdr-fixes/2026-12-05-p10b/`: brief, test-plan, dispositions) show the conventions this lane settled.

## What the step does (decided; do not reopen)
1. The native Executor applies `UpdateParameter`, `SetTimer` and `Stop` addressed to one of its components (Q2):
   - a parameter timeline per (component, key), owned by the Executor: updates ordered by effective instant, same instant in arrival order (UC-2); a late update (its instant already past) takes effect from then on, never retroactively; the component asks for "the value in effect at instant t";
   - `block_boundary` (UC-4): looked up at the instant of a block's first sample; `atomic_realtime` (UC-5): looked up at the step after receipt, effective when `until ≥ effective`;
   - a component parameter declared `cold` or `hardware_timed` is refused at `prepare` (a new refusal; check it against the user-facing promises — components are Rust-only today, EA-16 — and name the rule in the text); MA-24 gains the sentence that an applying Executor may refuse classes it cannot apply at `prepare`;
   - `SetTimer`: `on_timer(token)` delivered on the first step with `until ≥ at`; in Simulation the Executor books a wake at `at` with `ctx.time.schedule` (TM-16c), in device-paced classes the data thread's pass does it; tokens distinguish timers; no cancellation (a stale token is the component's to ignore);
   - `Stop` of a component: its `stop(Orderly)` once, then it is no longer stepped; `cleanup` stays at the end (NX-8);
   - `Command` and `Emit` addressed to a component still fail the step (NX-7 narrowed to them). NX-6's refusal handling is NOT changed here (stage C′, F-1).
2. One function decides values and timer firing for both classes (§5.5, P4); the only class-dependent code is how the Executor is woken.
3. Spec text: NX-5…NX-8 rewritten for applying, MA-24's sentence, the parameter ABI in spec 14 §2 (names and types are yours to propose in the plan — O6: the timeline lookup, `on_timer`, `Stop`), KL-24's component-Action half (draft only; KNOWN_LIMITATIONS.md is lane 1's).

Not in this stage: NX-6/F-1 and `session_spec` (C′), PDU (D1), SampleClock owner and OMITTED (D2), generated waveforms (E), server and Python (F).

## Operation sequences and expected results (the plan covers each; add what the code needs)
| # | Sequence | Expected |
|---|---|---|
| C1 | `block_boundary` parameter; an update effective at instant e; blocks straddling e, in Simulation and on the FakeDevice | a block whose first sample is before e uses the old value; the first block starting at or after e uses the new one |
| C2 | `atomic_realtime`; the update arrives while blocks older than e are still queued | applied from the first step with `until ≥ e`, in processing order |
| C3 | two updates of one key at the same instant; two at different instants arriving out of order | same instant: arrival order wins (last arrival is in effect); different instants: effective-instant order |
| C4 | an update whose instant is already past when it arrives | in effect from the next lookup on; earlier lookups (already made) unchanged |
| C5 | a component declaring a `cold` or `hardware_timed` parameter | `prepare` refused, the rule named |
| C6 | `SetTimer(at, token)` with no input arriving; two timers at one instant; a timer at an instant already past | Simulation: fires at exactly `at` (a wake was booked); same-instant timers in arrival order; a past timer fires on the next step; device-paced: fires on the first pass with `until ≥ at` |
| C7 | `Stop` of a component, then another Action to it, then the Run's end | `stop(Orderly)` once; never stepped again; later Actions to it: state what happens (refused at the Executor, counted, or ignored) and pin it; `cleanup` once at the end |
| C8 | `Command` or `Emit` addressed to a component | the step fails (NX-7) |
| C9 | two components updating each other at the same instant | `STEP_LIVELOCK` (MA-30) |
| C10 | the same Spec with updates and timers in Simulation, twice | identical Actions, ids and outcomes (NX-9) |
| C11 | device-paced (FakeDevice): an update and a timer applied on the data thread; the responder's behaviour changes after the update | the effect observed in a booked burst or a capture, at the expected instant |

UHD/hardware behaviour relied on: none new (no radio rule changes; invariant 35). State any assumption about the data thread's pass timing as INFERRED.

## Test plan format (AGENTS §9 step 2)
For each sequence: test name and file, 1–2 asserts, how the assertion observes the behaviour, the wrong implementation that fails it. Pure decisions (the timeline, the timer rule) tested as pure functions; the coordinator, thread and device-path tests kept for wiring. New tests in new files (avoid `tests/reactive.rs` and `tests/uhd.rs`). No wall-clock oracle; FakeDevice tests keep stage B's margins (data thread starved ≥ 100 ms before correct code can fail). List the mutation rows you will add (id, file, Rust token anchor old→new, killing test); ids must not collide with existing ones (check mutations.json).

## Report
Write the plan to `~/.cache/ezsdr-fixes/2026-12-05-p10c/test-plan.md`; report its path, the ABI you propose (names, signatures), open questions with path:line, and the KL-24 draft change. Stop there.
