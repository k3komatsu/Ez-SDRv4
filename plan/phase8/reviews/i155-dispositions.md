# #155 — dispositions (orchestrator, 2026-12-16)

`mech:invariant-outside-type`, risky (a new refusal at connect). Split from #153: the UHD transmit path's unchecked instant reads and tick additions near the end of the stream clock's range. Opus's first brief classed every site proven or out of range on the premise that device time stays near 0; Neon's plan review refuted the premise (a Fake `StepBack` or a PPS follower below 0 reached several sites). Owner (2026-12-16, issue comment): enforce the range once where device time enters — at connect a device whose time is outside [-2,000,000, 2^62] ticks is refused (UR-40). Plan: [i155-brief.md](i155-brief.md), [i155-test-plan.md](i155-test-plan.md).

Fix: `DeviceAuthority::new` checks device 0 at the anchor `now()` extrapolates from and each follower once after the time set; a refusal reaches the client as `EA-7: <binding>: UR-40: …`, a failing follower read as UR-7 (its loss marked, UR-5h). Every listed transmit-path site carries a `// fits (#155): …` comment with its proof; no behaviour change there.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| plan | Neon (FAIL) | M1: the range premise is unenforced (Fake `StepBack`, PPS followers to −2,000,000); M2: L-A wrong for n = 1; M3: site 15 misclassified (UR-28 lateness-overflow early return); comment texts wrong | M1 → owner decision UR-40; M2, M3 and the texts fixed in the revised brief |
| re-check | Neon (PASS) | minors: two bounds to tighten; UR-40 placement; `*Test:*` clause | Folded into the implementation |
| re-check | Opus (PASS) | minors: a follower-read-failure test; placement and "as its last step"; L-C's unsent repeat | Folded in |
| code | Opus (PASS) | m1: a `format!` rewritten only to dodge a mutation anchor; m2: missing blank line before `*Test:*`; m3: brief L-C; m4: "first anchor" exact only on the manual clock | Fixed: `set_time::call_failed` reused; spec formatting and wording; brief |
| code | Neon (PASS) | minors: the follower-read test's loose assertion; the same `format!` | Fixed: root allocation and both leaves marked lost asserted |
| fix | Neon (PASS) | all CLOSED | — |

Left outside UR-40 (owner's "once"): a device time that jumps during a Run (a mid-Run Fake `StepBack`, extreme `drift_ppm`, a custom `Device`), and Runs of 2^60 ticks or more (about 183 years at 200 MHz).

Implementer: DeepSeek V4.1 Flash from the Opus-drafted, reviewed plan (the first step under the 2026-12-16 implementer rule); code passed both reviews on the first round.
