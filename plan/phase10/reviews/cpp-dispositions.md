
<!-- from dispositions.md -->

# Stage C″ review — dispositions (decided by the orchestrator, 2026-12-06)
Terra PASS (2 minors); Opus FAIL (1 major, spec text only; 3 minors).
| Source | Finding | Disposition |
|---|---|---|
| Opus M1 | KC-24's refusal table (design/06:307-321) lacks the new `ezsdr.target` NX-7 row; its Test line names no test | Adopted: add the row and name the new test. Text only; checked by the orchestrator, no re-check. |
| Opus m1 | NX-7 sentence and N3 omit a Command from another Module (kc_23 relies on it) | Adopted: text. |
| Opus m2 | Changes rows cite "O7", which plan/phase10/01-design.md:616 uses for another decision | Adopted: cite "owner 2026-12-05" instead, in design/06, design/14 and the Phase 10 overview row. |
| Opus m3 | PCP61 duplicates PCP63 | Adopted: drop PCP61. |
| Terra m1 | Precedence against earlier checks and a same-named resource not pinned | Noted; correct by inspection (both reviewers); no test added. |
| Terra m2 / KL | KL-24 draft must distinguish Session refusals from scheduled/Module Command/Emit failures | At landing with the KL text the owner sees. |
| Both | Spec Run's scheduled Command to a component fails at the first step; refusing it in validate() would be better | Kept for C″; a later question for the owner (user-visible), listed at landing. |

## KL-24 text — owner, 2026-12-06
The owner approved `kl24-draft.md` ("kl24 ok"). It replaces KL-24 whole at the landing after #74, applied by the orchestrator. The validate() question at its end is asked separately.

## Scheduled Command/Emit to a component — owner, 2026-12-06
Decided (owner "ok" to the recommendation): `validate()` refuses a Spec `schedule` entry whose Action is a `Command` or an `Emit` addressed to a component declared in the Spec's graph, with the NX-7 reason, before the Run starts. A component's or another Module's Command/Emit to a component still fails the Run at the step (not statically knowable). Lands as a small addition to C″ (call it C″-2), after D1 S1 is committed (one implementer per tree). KL-24's approved text changes accordingly at landing: "from a Spec `schedule` entry" moves from the run-time failure to a `validate` refusal.
