# 8c-2c — dispositions (orchestrator)

Raw reviews, reports, failing-first logs and row runs: `~/.cache/ezsdr-fixes/2026-12-11-8c2c/` (outside the repository). The step was not risky (no test plan, no Sol plan review); each sub-step was reviewed by Opus and Gemini Neon, the whole step by Sol with Neon beside it.

## 8c-2c sub-step 2c-1 — dispositions (orchestrator, 2026-12-11)

Reviews: `opus-2c1-review.md` (PASS: 4 minors, 4 notes), `neon-2c1-review.md` (FAIL: 2 majors, 3 minors, 3 notes). Decided by the orchestrator. No Provider behaviour changes in this fix round; tests, the header and rows only.

Adopted (fix round 2c-1-fix):
1. **Neon M1 (major, test power; with Opus m1, m3)** — S8. (a) First run S8's 10 ms pass with the new assertions below and keep the log (`2c1-fix-failing-first.log`): it settles whether a device stop delay equal to T leaves the UHD port unusable (`marked_lost()` after the end, or a refused repeat after the Stop) as Neon computes (the zero play's ACK misses `s + W` by the owner's poll step). Report the outcome either way. (b) Then use a delay that leaves room for the poll step (5 ms, the order of B6's measured overhead) plus 0; assert `!pair.uhd.device.marked_lost()`, the UHD end row's `end_kind == "observed"`, `u_tick − s_uhd ≥ delay + 66 560 samples` (so the delay is observed), and the UHD `tx_stop_applied` bound equal to `s_uhd + W` from the shared rule (and the Mock's bound equal to its own `s + W`). Fix the comment about the edge (Opus m3). If (a) shows the port going unusable at delay = T, that is an 8c-3 item (T must cover the device overhead plus the owner's poll step), recorded by the orchestrator, not a code change here.
2. **Neon M2 (major, test power; with Opus m4)** — S1 and S6 compare the record's target with the exact `TimePoint` each booking asked for (zero tolerance), and S1 asserts the played span (`samples ≥ 30 000`, so `wraps ≥ 30`). Add the UHD-side S1 row the report said could not exist (the booking start, or the `issue` row's `at`), killed by S1.
3. **Neon m1, Opus m2** — S7 asserts the UHD side has no `upload` row and has the `end` row with `cause == "cancelled"` and `radiated == false`. Retarget RP2C-14 to the cancel decision (the `Phase::Uploading` arm of the cancel, symmetric with RP2C-13), not the rejection log.
4. **Neon m2, Opus n3** — S2 compares `BurstRecord.late_by` across the Providers (and with the event's `late_by_ns`); S5 books the `send` with `DROP` (RM-12); S6 checks the hash against the first waveform.
5. **Neon m3, Opus n1** — header: raw queue codes are in `ezsdr.radio.uhd.async`, not the `replay` rows; the loss difference holds for a single Replay device too (UHD closes the record at the expected end, KL-58/KL-16), not only a bundle; `rsubmit` aligns the two decision instants, so the UHD control thread's poll delay (≤ 1 ms on a real Session) is not compared. Compare the sealed Manifest's envelope `replay` object between the Providers once (S1).
6. **Opus n2, Neon N2** — `replay_pair` calls `replay_pair_with`; `tx_refusals` reuses `tx_cancel_events`' filter; `root_of` reuses `tx_device_tick`'s formula (or the other way round); drop the assertion that cannot fail.
7. **Neon N1** — after `mark_lost()`, run `after_loss` over every Replay call, not only `replay_poll`.

Carried to 2c-2: Opus m1 — F2 compares the moved start and `late_by` of a booking right after a Stop on both Providers, which pins the UHD in-flight term from above.

Process (Opus n4): mutation rows run only through `remote_mutate.py`, which the orchestrator runs; do not apply rows by hand even in a copy (the brief says so; AGENTS §9 allows a debug copy only to debug one row the runner reported).

Rejected: none.

## 2c-1 fix round — re-check dispositions (orchestrator, 2026-12-11)

Fix report `2c1-fix-report.md`; rows of the fix round 48/48 killed (`2c1-fix-mut/run.log`; RP2C-14 retargeted, RP2C-17 new). Opus re-check `opus-2c1-recheck.md`: PASS on items 1–7, no major. Decided by the orchestrator:
- Item 1(a) (a device stop delay equal to T leaves the UHD port unusable: the zero play's ACK misses `s + W` by 35 790 ticks, under one 200 µs owner poll step): **a value question for 8c-3, not a Provider defect** (T is everything rate-independent from the receipt to the zero-play ACK, owner and host included; excluding the poll would let the radio pass the promised bound). 8c-3 item: report the slack `s + W − ACK` per rate through the Module (`hw_8c2b_stop_bound_*`), ≥ 10 trials at 1 MS/s, and check that T covers the device overhead plus the owner's wake. Goes to `01-replay.md` §7.2 at landing.
- Carried to 2c-2 (minor-only, no re-review): the stale "at the bound's edge" doc at `parity.rs:4282`; the `envelope.replay` comparison must require the object to be present; the header's sentence that only F2 pins the Stop bound from above (S8 does too); S7 asserts an `end` row exists with a message before indexing it.

## 8c-2c sub-step 2c-2 — dispositions (orchestrator, 2026-12-11)

Reviews: `opus-2c2-review.md` (FAIL: 1 major spec text, 4 minors, 6 notes), `neon-2c2-review.md` (FAIL: 1 major test power, 5 minors, 3 notes). Full lists: `2c2-mut/run.log`. Decided by the orchestrator; no Provider behaviour change.

Adopted (fix round 2c-2-fix):
1. **Opus M1, Neon m2 (major, spec text)** — MR-43's new sentence (`design/09-mock-radio.md:241-244`) claims equal Stop ends, texts and starts. Narrow it to what the parity tests pin: the refusal codes, the earliest start and lateness for one decision instant, and the Stop bound `max(s, at) + W` (both ends lie within it; the Mock records the bound, the UHD Module the observed UNDERFLOW); name the lease and loss as not modelled. No claim leaning on KL-16's loss bullet.
2. **Neon M1 (major, test power; with Opus n1, Neon m5)** — F5's before-issue pass must observe that the Stop did not radiate on UHD: `tx_stop_applied["bound"] == tx_stop_applied["at"]`, UHD `replay` rows 1 `upload`, 0 `issue`, 1 `end` with `cause == "cancelled"`, `radiated == false`; and a follow-up booking right after the Stop gets no Stop bound on both Providers (so RP2C-25, the doubled issue lead in `Control::stop_replay`, is killed by F5). The issued pass checks `cause == "stop"`, `radiated == true`, `end_kind == "observed"`, `!marked_lost()`.
3. **Opus m3** — F5's issued end also bounded from below by `at + 66 560` samples (the fake's held buffer), as S8 does.
4. **Opus m4** — F5's Stop instants derived from `replay_terms(1).tx_issue_lead_ns` (no hard-coded 5 ms).
5. **Opus m1, Neon m1, Neon n3, Opus n3** — UR-34's new sentence narrowed to what is true: which rehearsals share the grid constants, that `upload_only`'s rehearsal books 512 Ki frames (the fake's DRAM), that both sides of the Stop bound are booked in `rehearsal_hw_8c2b_stop_bound_to_the_tick` and the pure `verdict_stop` cases. Correct the Changes row's list of previously unrehearsed cells. (Adding the inside/outside pair at 200 MS/s and two ports is not required.)
6. **Opus m2, Neon m4, Opus n5** — `parity.rs` header updated for F2/F3/F5 (`rp_*`, which tests read the Replay rows, what F2 and F3 leave uncompared, no "compared against each other" for Stop ends); UR-21 and UR-26 Test lines name the parity tests that pin them; F2/F3 cite UR-28b where meant.
7. **Neon m3** — F2's "old bound" is `at_or_after(s + 10 ms) + 5` samples (`tx_samples_after`), not +5 root ticks.
8. **Neon m5 (F3)** — the Mock's lateness in F3 compared exactly (no ±25 ns).
9. **Neon n2 (pre-existing bench hazards in `replay_run.rs`, 8c-3 runs these)** — `repeat_stop_repeat` with `stop_after < 0` asserts the Stop's applied instant is before `at` (else the cell is inconclusive, not a pass); `upload_only` takes its receipt after the submit's hand-over is known, or widens the 500 ms margin for the 1 GiB cell with a stated reason — the implementer picks the smaller change and says why; rehearse both.

Noted, no change: Opus n2, n4 (the tick-exact issue edge stays with the Provider tests); Opus n6 / owner: KL-16 does not say that MockRadio's Stop end runs to the bound while the USRP ends earlier — goes to the owner at landing with the KL-16 loss sentence.

Rejected: none.

## 2c-2 fix round — re-check dispositions (orchestrator, 2026-12-11)

Fix report `2c2-fix-report.md`; rows 58/58 killed (`2c2-fix-mut/run.log`, RP2C-25 now killed). Opus re-check `opus-2c2-recheck.md`: PASS, items 1–9 closed, 2 minors, 5 notes. Minor-only, so no further re-review; the orchestrator made the two text fixes itself (fmt, rules.py, clippy `--features uhd --all-targets` and the fake's `replay_rehearsal` tests on sim03 pass):
- m1: MR-43's last sentences now say the Mock's loss stops every device at its instant (MR-20) where the UHD Module's others play to their lease end (UR-29), and that the UNDERFLOW must lie inside the bound (UR-39); "refusal codes" became RM-13's refusals as `radio.COMMAND_REJECTED` (n5). The false "models no loss" came from this disposition's own item 1 wording.
- m2: `upload_only`'s failure text names the wait and the INFERRED 200 MB/s; spec 18's Changes row marks it INFERRED for 8c-3.
Notes: n1 left (UR-34 names `verdict_stop_side`; its rehearsal is in the plain Test list); n2 no row (the Fake never overshoots, so a row deleting the `verdict_stop_side` call cannot be killed by a default-suite test; the pure 99/100 pair pins the verdict); n3 → 8c-3 item: the −3 ms Stop cell is inconclusive whenever the bench's submit latency is ≥ 3 ms (`EZSDR_REPLAY_SUBMIT_LAG_MS` does not move the wake) and its panic skips the later rates; n4 no change.

## 8c-2c — Sol code review dispositions (orchestrator, 2026-12-11)

Reviews of `4e4cd00c..c4b2a5dc`: Sol `sol-code-review.md` (FAIL: 3 majors, 4 minors), Neon beside Sol with the same prompt `neon-sol-review.md` (FAIL: 1 major = Sol 2, 2 minors, 3 notes). Decided by the orchestrator; no Provider behaviour change. All in the bench bodies and tests 8c-3 will run.

Adopted (fix round sol-fix):
1. **Sol M1 (RF safety)** — `hw_8c2b_upload_only` is not "no RF": a driver stalled past the issue edge lets the owner issue the play before the Stop. Remove the unconditional no-RF claim in `hardware.rs` (the comment block before the 8c-2b tests) and UR-34; the test is listed with those that need the owner's attenuator confirmation. Keep the guard and the Manifest assertion (they detect it after the fact).
2. **Sol M2, Neon M1** — `issue_lead` and `repeat_stop_repeat` require positive evidence for every expected repeat: its `issue` row(s) on the expected ports with the booked `at`, its BurstRecord with the booked target, and no `radio.COMMAND_REJECTED` / `radio.DEVICE_LOST` for it; a refused play (`QueueFull`, R6/R7, a loss) fails the cell. Rehearse the failing side on the FakeDevice (the existing `rp2b_e15_r7_*` fault: `QueueFull` on the first play, and on repeat 2's head).
3. **Sol M3** — the pre-start Stop cell books repeat 2 from `at + W` once `verdict_stop_side` confirms the Stop was applied before `at` (not from the submit allowance), and every Stop verdict asserts the `tx_stop_applied` bound equals the shared rule's (`max(s, at) + W` from the applied `s`), so a post-Stop floor 1 ms late fails. Rehearse it.
4. **Sol m5, Neon m1** — `verdict_stop_side` runs before `verdict_start` in `repeat_stop_repeat`, and `stop_once` calls it for a negative `stop_after`; an inconclusive cell is reported as such and does not abort the remaining cells of the hardware test (collect the verdicts, print each, and fail at the end only on a FAIL; an inconclusive cell is printed and counted, not a pass). UR-34's sentence says so.
5. **Sol m6** — the Stop sweep matches one end row to each expected port (as the ACK reader does by channel).
6. **Sol m4** — S1's comment and spec text describe it as comparing records; cite `rp2b_n4_the_play_is_held_until_issue_lead` for the device-call timestamp (no device-side observation added).
7. **Sol m7, Neon n2** — `rsubmit` shares the advance/push/barrier sequence with `submit` (only the final Mock step differs); RP2C-23's anchor shrunk to the smallest unique suffix (read it in place; the row must produce the same mutant); the 66 560-sample comment (66.56 ms, not 13.312 ms); `assert_refused_then_served`'s always-true `tail_shared` removed; the repeated `plan_dram(...)` in one helper; the `end_of` alias removed.
8. **Neon m2** — MR-43's citations: the UNDERFLOW end and bound are UR-28b/UR-28d (not UR-39); the lease after a loss is UR-29a (not UR-29). (The orchestrator's own wording in the 2c-2 re-check fix.)
9. **Neon n1** — S2's exact `late_by` equality must not depend on the phase of `arm()`'s zero upload: compute each Provider's expected value from its own receipt tick (as F2 does) or align `uhd_t0` to the sample lattice in the pair's setup; state which.

Rejected: none. Re-check after the fix: the Opus re-check reviewer with Neon beside it (the fix changes bench verdicts).

## Sol fix round — re-check dispositions (orchestrator, 2026-12-11)

Fix report `sol-fix-report.md`; rows 58/58 killed (`sol-fix-mut/run.log`). Re-checks: Opus `opus-sol-recheck.md` (items 1–9 PASS; new major A, minors B, C, notes), Neon `neon-sol-recheck.md` (FAIL: M1, M2 = Opus A, minors m1–m3, notes n1, n2). Decided by the orchestrator. Fix round sol-fix2 (bench verdicts only, no Provider change):
1. **Opus A, Neon M2 (major)** — item 4 re-decided: a hardware test whose cells are collected by `replay_run::Cells` runs and prints every cell, then fails when any cell is FAIL (FAIL) or, failing none, when any cell is inconclusive (INCONCLUSIVE, its own message), and prints one machine-readable `VERDICT <test> PASS|INCONCLUSIVE|FAIL` line as UR-34's other bench tests do. A skipped cell (`Ok(None)`, no transmit channel) is counted as skipped, never as passed, and a test that passed no cell is not a PASS (Neon m2, Opus note). UR-34's sentence follows.
2. **Neon m3** — a late Stop wake does not hide a broken Stop: `Stopped::verdict()` (bound, end, ACK, the unusable-port refusal) runs first; only if it passes does `verdict_stop_side` make the cell INCONCLUSIVE.
3. **Neon M1 (major)** — `served` matches one `issue` row to each expected port by its `port`, per booking (a 2-port cell with both rows on port 0 fails).
4. **Opus B, C, Neon m1** — `served`'s checks become a pure `verdict_served(...)` (like `end_ticks_of`, `verdict_stop_bound`) with a failing-side unit case per branch (device lost, a missing issue row, a wrong port, a missing BurstRecord, a wrong `at`, a wrong target); the device-lost check reads events with the same delivery-cut check as the `COMMAND_REJECTED` one; the exact check is per booking (an on-time repeat 1 in a shift −1 cell is still checked against its booked instant and sample), so UR-34's on-time sentence holds; the rehearsal's shift −1 cells call `stopped.verdict()`.
5. **Notes** — Opus: the owner/Provider wording at `hardware.rs:4568`; `verdict_stop_bound`'s doc says what it catches and no more; the one lattice rounding written out in three places becomes one helper. Neon n1: the "no-RF test" error text; n2: S2 asserts `errors.len() == 1` before indexing.
Re-check after: Opus and Neon again (this is the last allowed re-check of these verdicts; what remains goes to the gate's review record).

## 8c-2c — findings by source and severity (orchestrator, 2026-12-11)

| Round | Sol (major / minor) | Opus (major / minor) | Neon (major / minor) |
|---|---|---|---|
| 2c-1 review | — | 0 / 4 | 2 / 3 |
| 2c-1 fix re-check | — | 0 / 1 | — |
| 2c-2 review | — | 1 / 4 | 1 / 5 |
| 2c-2 fix re-check | — | 0 / 2 | — |
| Code review | 3 / 4 | — | 1 (= Sol 2) / 2 |
| Re-check 1 of the code review's fix | — | 1 / 2 | 2 (one = Opus's) / 3 |
| Re-check 2 (final) | — | 0 / 1 | 0 / 1 |

Every major and minor was adopted except where a disposition says otherwise; none was rejected. No Provider production code changed in the step; the FakeDevice's `reached` answer after a loss was the only fake change. Neon found the deeper test-power majors in 2c-1 (S8, S1) and the surviving row RP2C-25 in 2c-2 before the run confirmed it; Sol found the bench-verdict majors no sub-step review had reached (a refused play passing, the upload test's no-RF claim).

Mechanisms: every major was test power (a verdict or parity check that did not observe what it certified) or spec text that overclaimed; none counts toward a strike (AGENTS §6). Item 1(a) of 2c-1 (a device stop delay equal to T makes the port unusable) is a value question for 8c-3, recorded in plan 8c §7.2.

## 8c-2c — gates (orchestrator, 2026-12-11)
The first gate failed one step: `rules.py` found 25 links in the Sol review record (`8c2c-sol-code-review.md`) whose targets carried `:line` and did not resolve (a local run before the record was tracked had not checked it). Every other step passed (test 5171, `--features uhd` 1470, Python 270 on 3.14 and 3.9, e2e, mutation 5619/5620). The links were rewritten with the line outside the target, KL-16 (owner) and handoff were added, and the gate was run again on the final tree: PASS (`8c2c-gate.json`); mutation 5619/5620, the one survivor phase7/G09, listed in `known-survivors.txt`.
