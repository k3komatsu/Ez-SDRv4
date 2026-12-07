# Brief — Phase 10 stage C′: Session components (Kernel)  (orchestrator, 2026-12-05)

Worktree `~/local_work/Ez-SDRv4-p10`, branch `work/p10`, on top of stage C (HEAD 75131d34; stage C is reviewed and awaits its gate after #74 and stage B land). Risky (identity: the implicit Spec's hash; lifecycle: a Session's refusals). AGENTS §9 steps 1–8: implementer's test plan → Sol plan review → code in sub-steps (Opus + Terra each) → full mutation run → Sol code review. No server, protocol or Python change (stage F, after #74); everything is driven through `RunHandle` / `session::connect` in Rust tests.

## Decided (owner 2026-12-05, plan/phase10/01-design.md decision log; Fable review plan/phase10/reviews/fable-design.md)
1. **session_spec (M3 = A).** `connect(profile, initial, session_spec)` where `session_spec = {graph, inputs, policies, extensions}` under one schema; it is merged into RS-12's derivation (SB-22c) and into the Spec's hash. Absent = today's implicit Spec, byte for byte (hash unchanged).
2. **NX-6 (B1 = A).** A component Action the Run refuses (admission or dispatch) is dropped, counted and reported with an event; the Run goes on (Session and Spec Run alike). Only an Executor-internal error fails the step. Stage C's kind-first NX-7 (`Command`/`Emit` to a component fail the step) is an Executor-internal refusal and stays — check this against the owner's wording and bring it back if they collide.
3. **EA-14's default child (M2).** The default child profile (the parent's minus `feed`) also drops the parent's Islands, so `run(spec)` from a Session whose session_spec placed components is not refused by MA-39 ("island places unknown component").
4. RS-13 needs no change (`SetParameter` already carries `Target::Component`); pin it with a Session test (INFERRED by Fable: no Session test drives it).

## Orchestrator's decisions to make in the plan (propose, I decide)
- The NX-6 event: kind name, source (`EventSource::Component`, stage B), payload ≤ 32 bytes (RS-32), and its RS-34a row (no second limiter). Default reaction `record` (not `mark_artifact`).
- Merge rule of session_spec with the derivation: a graph component name colliding with a derived resource/output name, an Island that places an unknown component, `inputs` ids — refused at `connect` with which rule id.
- Where the `session_spec` schema lives (`schemas/`, regenerated; `schema_freeze` green; no SCHEMA_CHANGELOG, no version bump).

## Sequences (expected results; the plan adds its own)
| # | Sequence | Expected |
|---|---|---|
| S1 | connect(profile, no session_spec) | implicit Spec and hash identical to today's (golden from HEAD) |
| S2 | connect(profile, session_spec{graph: responder on Island i}) ; Simulation | Spec hash covers the graph; the component steps; a second connect with the same fragment hashes alike, a changed one differently |
| S3 | Session with a Reactor; the TX side ended (Provider stopped or its clock ended); the Reactor pushes a burst (Fable #1) | Run stays `Running`; the refusal is counted and one event delivered; later Actions still applied |
| S4 | Session; `SetParameter{Target::Component, key, v}` on an `atomic_realtime` key | the component reads v from the step at or after its instant (stage C's timeline) |
| S5 | connect(session_spec) then `run_child(spec_without_graph)` with the default child profile (Fable #9) | admitted; the child runs |
| S6 | session_spec with `policies` overriding `PROCESSOR_DEADLINE_MISS`'s reaction | the policy is in the Spec and its hash and takes effect |
| S7 | session_spec with `inputs` (a waveform) used by a component | the input is declared, hashed and resolvable (SB-20a) |
| S8 | an Executor-internal error in a Session component | the step fails as KC-30 says (not dropped) |

## Spec text the stage makes true or false
RS-12, SB-22c / SB-T2, NX-6 (and N-numbered notes of spec 14 that cite the old NX-6), EA-14 (spec 16), MA-39's interplay, KL-24's Session half (Kernel part only; the user-visible half closes in stage F — KL text at landing, owner).

## Rules
As stage C's briefs (no commit/push/rebase; rows only through simq + remote_mutate; debug copies in their own /tmp target dir, deleted; no background loops; chmod 644 new files; `cargo fmt --all`).

## This launch: the test plan only (AGENTS §9 step 2)
Write `~/.cache/ezsdr-fixes/2026-12-05-p10cp/test-plan.md`: for each sequence S1–S8 and any you add (state or failure paths you find), the test, what it asserts, how it observes it, the wrong implementation that fails it, and its mutation rows (Rust token anchors; `plan/maintenance/tools/mutations.json`); the orchestrator's open decisions above with your recommendation for each (one, with the rejected alternatives); the sub-steps (each leaves the tree green); the spec text each sub-step makes true or false; facts you rely on with path:line, marked VERIFIED/INFERRED. Read first: design/04-run-and-session.md RS-12/RS-13/RS-14, design/03-spec-and-binding.md SB-20a/SB-22c/SB-T2, design/16-easy-api.md EA-14/EA-14a, design/14-native-executor.md NX-6/NX-7, design/05-module-api.md MA-39, crates/ezsdr-kernel/src/session.rs (`implicit_spec`, `connect`), plan/phase10/01-design.md and reviews/fable-design.md (M2, M3, B1). No code. Stop after the plan and report its path plus the open decisions.

## Launch 2 (2026-12-05): sub-step C′-1
The plan (Revision 3 plus the re-check dispositions at the end of `sol-plan-dispositions.md`) is final; first fold those dispositions into test-plan.md as Revision 3.1 (a short note at the top). Then implement **C′-1 only** (session_spec entry point and identity, as the plan's sub-step list scopes it), writing the re-check's corrected tests failing-first where they fall in C′-1. Add C′-1's mutation rows to `plan/maintenance/tools/mutations.json` (do not run them; never run `mutate.py`). Run `cargo fmt --all`, the Kernel crate's tests and the acceptance tests C′-1 touches, `cargo clippy` on the touched crates, and `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 75131d34`. Do not run tests under nohup. Kill processes by PID only. Do not commit. Self-review is waived (the orchestrator runs the Opus + Terra sub-step review). Report: files changed, tests added (name → plan id), mutation rows added, command results, anything in the plan you changed or could not do. Then stop.
