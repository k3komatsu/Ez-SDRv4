# #124 — review dispositions

Raw reviews outside the repository (~/.cache/ezsdr-fixes/2026-11-21-n124/: sol-plan.md, sol-code.md, opus-recheck.md, terra-recheck.md). Step 0: Opus draft (n124-design.md), Fable 5.2 review (n124-fable.md), owner decisions (n124-brief.md, top).

# #124 test plan v1 — Sol review dispositions (decided by the orchestrator)
Sol: FAIL, 4 major, 3 minor, and a trimmed plan. All adopted:
- M1 (0.1/5.1 fail on correct code near the absolute floor / continuous interiors): exact boundary cases ((0, 1e-12), (1e12, 1e12-1) and their next representable values outside); continuous interiors and endpoints tested separately.
- M2 (2.7/4.2 do not isolate the Prepare guards): Range fixture for the next_up(20) case; SB-44a its own near-but-different payload with effective = preview; a 1-ulp false `requested` echo at Validate and Prepare; 4.2 with an empty preview and the bogus close coercion only at Prepare.
- M3 (Session cannot set Reject): Session cases assert the recorded coercion and warning (incl. the non-coercible key); close-admitted/far-refused under Reject through a Spec schedule.
- M4 (no runtime over-limit refusal): Mock `ideal`, TX enabled, gain 3.0, envelope max 3.0, update next_up(3.0) → RM-19, zero dispatch, effective unchanged (replaces 7.6).
- Minors: drop 1.3 and R4 as planned (or retarget R4 to a case 1.x kills); 5.7–5.8 both ulp directions (N=3, N=11), a Set with no close member, discrete spacing checked analytically against both radii; FakeDevice `apply` trace; a 1-ulp reversed-band RF case; Python asserts the Manifest's Spec keeps v.
- Trim exactly as Sol's "Recommended trimmed plan" (tables for pure rules; one Spec Run per Provider; one Session case; drop repeated policy matrices, 0.7's sweep, 4.6, the ideal whole-hertz Run); R15 retargeted to bypass `close` at Grid::snap; J228/J244 re-anchored.
- No plan re-check (AGENTS §9 step 3 allows at most one; the findings are concrete and the code review follows): the implementer amends the plan to v2 and implements failing-first.

# #124 code review dispositions (decided by the orchestrator)
Full mutation lists before Sol (289a5da7): 3594/3595 (G09, known).
Sol (sol-code.md): FAIL, 3 major, 2 minor — all adopted:
- M1: RM-8 snaps Int bounds/Set members that MA-12 compares exactly → keep the scalar kind through grid selection; tolerance only for Num requests (an Int request/bound/member stays exact). Test: Sol's ideal frequency Set of two integers → the valid second member, Run proceeds.
- M2: KC-24 checks only the first coercion for a key → check every reported coercion for the key (any no-change coercion refuses). Test: Sol's two-coercion report.
- M3: the no-change refusal at prepare also hits Sinks → apply it to Provider reports only, as SB-6a says; a Sink's coercion keeps SB-46's path. Test: Sol's Sink sequence under accept is accepted and recorded.
- m4: the runtime test asserts the registered check's `proposed` (grid value) and `requested` (the Action's value).
- m5: spec text — SB-44a's precedence names the no-change check; SB-6a names the Action's value as `requested` at runtime; RM-8's uniqueness limited to discrete grids; MR-6: a near-integer Num snaps before the whole-hertz refusal.
After the fix: a narrow re-check by Opus + Terra (Kernel contract, majors).

Re-check of the fix: Opus PASS (2 minor, 2 notes); Terra FAIL (1 major, 1 minor).
- Terra major (an Int above 2^53 cast to f64 can be applied as another value with no coercion): downgraded to minor, not fixed in #124 — pre-existing (`number()` cast before this step), unreachable with the built-in ideal/x3xx grids (needs a custom Description with grid values ≥ 2^53); recorded for the pre-freeze rule check.
- Terra minor (fix-round kills not in mut-all.log): the fix round's log is mut-fix1.log (35/35 killed; copied from /tmp/n124-rows2.log).
- Opus m1 (S6A-17 coarser than its name): adopted — narrow the mutant to dropping only the tolerant member match.
- Opus m2 (Int exactness pinned only via Set): adopted — one Range{.., Int hi} case on the owner grid (channels.rs ~501).
- Opus note (Executors also keep SB-46's path): adopted — SB-6a's parenthetical names Sinks and Executors.
Minor-only: no further re-review.
