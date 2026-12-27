# Dispositions: a Run's input has a type of its own (pre-freeze A5, 2026-12-27)

Review by Neon: PASS, five minor findings; the orchestrator read the diff.

| Finding | Disposition |
|---|---|
| KL-57 still said to list a kept waveform's record as it stands, which worked before; KL-27's code span was broken and named captures only | fixed |
| No mutation row for `InputRef`'s refusal of unknown members after E22 and E28 went | fixed: INR-1 |
| `"hash": null` and `dispatched.v1.json` not covered by the two new tests | fixed |
| `ArtifactRef` in a justification of `kernel_surface_allow.txt` | fixed |
| No `input_ref.v1.json` of its own | not changed: seven schemas hold it under `$defs`, as OV-10 allows |
| A researcher who pastes a capture's record gets a refusal without the entry's place, and no helper picks the five members; the member that holds an input is called `artifact` | not changed: the refusal lists the five members, and a helper can follow at any time. The blind prediction before the freeze (workflow-ops, step 0) covers it |
