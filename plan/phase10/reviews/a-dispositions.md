# Phase 10 stage A — dispositions (2026-12-05)

Not risky (no test plan); self-review waived; implementer a Claude Sonnet subagent (handoff §5); review GPT-6.1 Terra alone (a step that changes no behaviour, AGENTS §9), then a Terra re-check of the fix round. Brief: [a-brief.md](a-brief.md).

| # | Source | Severity | Finding | Disposition |
|---|---|---|---|---|
| 1 | Terra | major | Vision §19 still defined a budget per block from arrival and handed a miss to the Policy table, against P10-4 | adopted, fixed (implementer): measured over each `step` in host time, a counted `PROCESSOR_DEADLINE_MISS`, no admission arithmetic |
| 2 | Terra | minor | `plan.rs` doc comment kept the withdrawn budget/block-period comparison as a forward obligation | adopted, fixed |
| 3 | Terra | minor | MA-39 carried withdrawal history in a DA-1 rule body | adopted, fixed (history to the Changes table) |
| 4 | Terra | minor | handoff §4 made the list of refusals that may lift after the freeze exhaustive | adopted, fixed ("at least"; others go to the freeze review) |
| 5 | Terra | minor | spec 14 N4's rejected alternative still named per-class Executor threads and a Phase 7 upgrade path | adopted, fixed |
| 6 | Terra re-check | minor | the fix described the hardware budget check as current (it is stage B) in Vision §19, `plan.rs`, MA-39's Changes row; the orchestrator found the same in TM-15, its Changes row, spec 14's scope row and Vision §22/§19's Normative line | adopted, fixed by the orchestrator: "no Executor checks a budget at run time yet" |

Decided by the orchestrator: MA-22's refusal text becomes "MA-22: a graph link closes a cycle" (the old text named Event and Action edges that never existed; behaviour unchanged, Terra confirmed the same stream-link cycles are refused). `plan/maintenance/33-radio-generality.md`'s withdrawal of decision 1 is on `work/n74` (64fbb468) and lands with it.

Mechanisms: none (no bug; wording and dead-code removal).
