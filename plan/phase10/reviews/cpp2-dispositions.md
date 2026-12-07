
<!-- from dispositions.md -->

# C″-2 dispositions (decided by the orchestrator, 2026-12-06)
- Review: Terra alone (small validate-time check, one shared string; decided by the orchestrator).
- Terra (`terra.md`): FAIL on format only, no major. m1 SB-16 carried a rationale clause ("because …") → removed, the rule keeps the refusal and its citation (fixed by the orchestrator). m2 the acceptance test's comment claimed no Module call → narrowed to "never reaches Running" (fixed by the orchestrator). Notes: no other path carries a scheduled Command/Emit to a component past validate (SessionSpec has no schedule; ActionTemplate has no Emit); PCP62's removal is right.
- `renames.txt` is needed as `--renames` at the gate (with C′'s `c2-renames.txt`).
