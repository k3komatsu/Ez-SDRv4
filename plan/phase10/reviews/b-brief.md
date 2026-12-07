# Brief — Phase 10 stage B: the native Executor in the device-paced classes, and PROCESSOR_DEADLINE_MISS

Lane 2. Worktree `~/local_work/Ez-SDRv4-p10`, branch `work/p10` (based on main `b5cb661b`, stage A landed). Implementer: a Claude Sonnet subagent (handoff §5). Never touch `~/local_work/Ez-SDRv4` (lane 1, #74) or any other checkout. Do not commit, push, rebase or switch branches.

**This step is risky** (AGENTS §9 step 1: it changes which thread runs the Executor and its components — a lifecycle and the boundary between the FakeDevice and the X310). So the order is: **(1) you write the test plan only, and stop and report**; Sol reviews it; the orchestrator adjudicates; **(2) then** you implement in a second run. In this run write no production code and no tests.

Read first: `AGENTS.md` (§2, §6, §7, §9 incl. Maintainability and *Hardware tests and bench values*), `plan/phase10/00-overview.md` (P10-2, P10-4, F-1 is NOT this stage), `plan/phase10/01-design.md` §3.1 items 3, 18, 21, Q5, Q6, `plan/phase10/reviews/fable-design.md` (M1, M4, must-haves 1 and 3, test sequences 2 and 10), `design/14-native-executor.md`, `design/06-kernel-coordinator.md` (KC-2, KC-2a, KC-21a, KC-24a, KC-36, KC-46…KC-46c), `design/04-run-and-session.md` (RS-27, RS-28, RS-31…RS-35, RS-34a), `design/05-module-api.md` (MA-14a, MA-30, MA-39), `crates/ezsdr-exec-native/src/lib.rs`, `crates/ezsdr-kernel/src/event.rs`, `policy.rs`, the coordinator's data-thread pass (`crates/ezsdr-kernel/src/coordinator/paced.rs`), and the Phase 5 responder (`crates/ezsdr-acceptance/src/responder.rs`, `experiments.rs` `ping_pong`).

## What the step does (decided; do not reopen)
1. **NX-4**: the native Executor accepts HardwareInLoop and Hardware (the device-paced classes), and is stepped by the coordinator's one data thread (KC-46), as Sinks are. No thread of its own, no affinity, no rt_policy (still refused, MA-39/KC-2a).
2. **Budget check (P10-4)**: in a device-paced class only, the Executor measures each component's `step` in host time (`host.monotonic`); when the component's descriptor declares a `budget` and the step took longer, it emits one `ezsdr.PROCESSOR_DEADLINE_MISS` event. Simulation never checks budgets (no processing time is charged; NX-9 unchanged). Default reaction stays `MarkArtifact`, severity Warning (`policy.rs`); the Run is not ended by a miss unless the Spec's policy says so.
3. **Source**: a new `EventSource::Component { island, component }` (Fable must-have 1), admitted by the Executor's root (RS-32's `EventSourceOutsideRoot` check), so RS-34a's per-(source, kind) rows count and bound each component separately. No second rate limiter in the Executor.
4. **Payload**: the Kernel's schema for `PROCESSOR_DEADLINE_MISS`, at most 16 bytes on the hot path (RS-32's 32-byte limit; the component is in the source): the budget and the elapsed time (both ns). Regenerate schemas; keep `schema_freeze` green; no version bumps.
5. **Spec text**: NX-4, NX-9's scope, spec 14's Not-in-scope row, TM-15/TM-21 and RS-27/RS-31 where they name the event or its source, KC-46 if it lists who the data thread steps; Vision §19's "no Executor checks it yet" becomes true-now text. The KL text (KL-24's hardware half and a new entry: the one data thread is shared, a slow component shows as link drops and late bursts, and a step that blocks the data thread more than `DEFAULT_HOST_BUDGET_NS` makes a client submit abort the Run, KC-21a — Fable M1) is drafted in the report for the owner; do not edit `KNOWN_LIMITATIONS.md` (lane 1 changes it).

Not in this stage: applying Actions (stage C), NX-6 / F-1 (stage C′), session_spec, PDU, SampleClock owner, generated waveforms, server or Python.

## Operation sequences and expected results (the test plan covers each; add any the code needs)

| # | Sequence | Expected |
|---|---|---|
| B1 | HardwareInLoop Run on the FakeDevice: native Executor with the Phase 5 responder; the radio receives a PING burst | prepare succeeds; the responder's PONG `TxBurst` is admitted and booked at its timed target; its BurstRecord exists; Run `Completed` |
| B2 | Same Spec in Simulation, twice | identical Actions and ids as today (NX-9); no `PROCESSOR_DEADLINE_MISS` even with a declared budget smaller than any step |
| B3 | Device-paced; component with budget B; one step takes B + δ on the manual host clock | exactly one `PROCESSOR_DEADLINE_MISS`, source `Component{island, component}`, payload {budget = B, elapsed = B + δ}; artifacts open then are marked; Run continues |
| B4 | Step takes exactly B; and B − 1 | no event (state which side of the boundary is a miss and pin it) |
| B5 | Component with no declared budget (Island without rt_policy) takes a long step | no event |
| B6 | Two components in one Island; A misses N + 5 times (N = the Run's per-row bound), then B misses once | B's first body is delivered; A's row counts N + 5 with 5 omitted; one `EVENTS_OMITTED` for A's row (RS-34a) — Fable test 10 |
| B7 | A component's step blocks the data thread past `DEFAULT_HOST_BUDGET_NS` (manual clock) while the client submits a Session entry | the Run fails as KC-21a says today (`Failed { run }` with its reason) — pin the current behaviour, Fable test 2 |
| B8 | Stop and cleanup of a device-paced Run while the data thread is stepping the Executor | every component's `stop` and `cleanup` called once (NX-8), no deadlock; the Executor is not called under a coordinator lock (KC-24a, mechanism `supplied-callback-under-lock`) |
| B9 | An Executor emits with a `Component` source naming a component outside its Island | refused (`EventSourceOutsideRoot`), as for any foreign source |
| B10 | `#[ignore]` hardware: the responder on an X310 loopback answers PING with a timed PONG | PONG received at its target on the loopback within the measured bound; its FakeDevice rehearsal in the default suite books the same boundaries (AGENTS §9 hardware-test rule) |

Hardware and UHD behaviour relied on: the X310 books a timed TX burst given the command lead of 5 ms (VERIFIED, stage 4a, `bench/2026-11-18-mt3`); a receive start lead of 10 ms suffices at 10 and 100 MS/s on an unloaded host (VERIFIED, same); the responder's reaction time on the data thread at the bench rate (INFERRED — the bench measures it; record the lead you need and why). A component's step measured with the host clock includes time spent waiting behind other components in the same pass only if the code measures it so: state what your measurement includes (Fable minor).

## Test plan format (AGENTS §9 step 2)
For each sequence: the test name and file, what it asserts (1–2 asserts), how the assertion observes the behaviour (which event, row, record, counter), and the wrong implementation that would fail it. Pure decisions (is it a miss, payload encoding, source admission) tested at that level; the coordinator, thread and device-path tests kept for wiring. New tests go in new files (not `crates/ezsdr-acceptance/tests/reactive.rs` or `tests/uhd.rs`, which lane 1 changes). No wall-clock oracle: use the manual host clock (`test_support`), never `sleep` to decide a verdict (mechanism `wall-clock-test-oracle`). List the mutation rows you will add (id, file, Rust token anchor `old`→`new`, the killing test); rows come with the code.

## Report
Write the plan to `~/.cache/ezsdr-fixes/2026-12-05-p10b/test-plan.md` and report its path, the open questions you could not settle from the code (with path:line), and the KL draft. Stop there.
