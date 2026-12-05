# Phase 10 design brief (AGENTS.md §9 step 0) — orchestrator, 2026-12-05

## Goal
Vision §67 Phase 10: "Processor/Reactor execution engines, with a minimal non-sample (PDU) data path". After it the Kernel freezes (v4.0): Phase 10 must exercise the Module API and a non-sample data path so that the frozen Kernel is known to carry Processors and Reactors (Vision §67 last paragraphs, design/vision/11-boundaries-invariants-and-roadmap.md:326-339).

## Owner decisions already taken
- 2026-12-05: Phase 10's design starts now, in parallel with Phase 8 (8c waits on the bench). Implementation runs as lane 2 in a worktree. Stages that touch `crates/ezsdr-server` or `python/` wait for #74's landing (branch work/n74).
- 2026-12-05: the Kernel amendments of the generality review — decision 1 (instance-wide narrowing to a new update class `untimed`) and decision 4 (UC-6 command grid wording) — are taken into Phase 10's first stage, because Phase 10 implements the same rules (RS-52, RS-17, UC-1…UC-6, MA-24). Source: plan/maintenance/33-radio-generality.md §6 (lines ~109-160) and its Sol record 33-sol-review.md. The HackRF/bladeRF Modules themselves stay after Phase 10.
- Standing principles: AGENTS.md §3 (Kernel small; Core validates, does not optimise; compile before RUN; modules talk only through Kernel contracts; schema-first), §6 (adversarial, minimal core, long-term benefit over compatibility, no version bumps before the freeze, "this should NOT be in Core" welcome, scope creep is a defect), owner memory "research project: stay proportionate — lean option first".

## What is carried into Phase 10 (collect and verify; this list is a starting point, not the scope)
- design/14-native-executor.md "Not in scope": components that apply Actions; threaded execution, RealtimeEmulation and hardware (KC-2); a component's processing time in virtual time (plan/phase5/00-overview.md R4); event edges (plan/phase5/00-overview.md §3).
- handoff.md §3 row "後の phase へ": event edge, an Executor that applies component parameters (UC-2…UC-6, MA-24), component budget in virtual time, MA-30 Action latency.
- Vision §19 (Processor and Reactor), §21–§22 (ports, DataContracts, cycles only across Island boundaries), §26 (inputs), §27 (update classes), §32 (driving model), §58 #12 (block-size independence), §65 invariants, §63.
- Phase 5's PING → Reactor → timed PONG (plan/phase5/) and the responder component in crates/ezsdr-acceptance.
- The "minimal non-sample (PDU) data path": what is the smallest DataContract/link that carries PDUs between components (not TUN/TAP, which is Phase 11).

## What the draft must contain
1. The user-facing contract: what an experimenter can and cannot do after Phase 10 (in a Spec, in a Session, from Python if at all), with one small example each.
2. Inventory: each carried item above, VERIFIED (path:line) as open, already done, or obsolete; and anything else the freeze needs from Phase 10 that the list misses.
3. For each design question, at least two alternatives with the reasons each is rejected; the principles that decide cases; what the choice makes impossible later.
4. The `untimed` update class and UC-6 wording merged into the update-class design, with the specs/rules each change touches (RS-*, UC-*, MA-*, KC-*, NX-*, EA-*, RM-*), and the Mock/hardware parity consequences (invariant 35; failure mechanism radio-rule-implemented-twice).
5. A check against existing promises (EA, RM, KL, Stream Contract, the 42 invariants) and against failure-mechanisms.md (which mechanisms this design could feed; e.g. wall-clock-test-oracle for threaded/real-time execution).
6. Staging: stages that each leave the tree green, which are risky (§9 step 1 definition), which touch server/python (must wait for #74), which need hardware, and rough size.
7. Decisions for the owner, numbered, one per item, each with a recommendation and rejected alternatives — only for user-visible matters (AGENTS.md §9 "What the owner decides"); everything else proposed as "decided by the orchestrator".

## Constraints on the drafting agent
Read-only. No edits in the repository, no builds, no git writes. Write the draft to ~/.cache/ezsdr-fixes/2026-12-05-p10/design.md (Japanese with English technical terms, `§N` citations kept). Evidence for every factual claim (path:line or URL), VERIFIED/INFERRED. Scope creep is a defect: prefer removing or deferring to building.
