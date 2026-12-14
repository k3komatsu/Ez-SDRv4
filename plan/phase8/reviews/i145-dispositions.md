# #145 — dispositions (orchestrator, 2026-12-14)

Raw reviews, reports, failing-first logs and row runs: `~/.cache/ezsdr-fixes/2026-12-12-d145/` (outside the repository). Design: [57](../57-receive-segment-history.md). Risky step (when items leave a timeline line and when the record is taken, across uhd-rx and `Provider::stop`; MockRadio's lifecycle of a settled receive segment). Lane 2 of two parallel lanes (lane 1: #146).

## Findings by source and severity
| Stage | Reviewer | Verdict | Majors | Disposition |
|---|---|---|---|---|
| Design (step 0) | Fable 5.2, GPT-6.3 Astra, Neon | sound with changes / unsound as written / sound with changes | several | Revision 1; O1, O2 (revised), O3 |
| Test plan | Sol 6.2, Neon | FAIL, FAIL | 5, 7 | all adopted (plan Revisions 1–2); re-check Opus + Neon narrow items to failing-first tests |
| S1 (timeline hand-back, UHD rows) | Opus, Neon | FAIL, FAIL | 1, 5 | fixed; Neon re-check PASS |
| S2 (UHD lifecycle) | Opus, Neon | PASS, FAIL | 0, 4 | stand-in thread replaced by a real `Rx` owner; then three fix rounds of one test (S2.11: a t = 0 tie, a held manual clock) — production code passed every review; O4, O5; Neon PASS |
| S3 (MockRadio) | Opus, Neon | FAIL, FAIL | 1, 3 | `tune` row at a same-origin restart (rows kept as before #145 via `origin_row`); real cancels and a channel-less stream in S3.2; Opus + Neon re-check PASS; O6, O8 |
| Full lists (cf16b4e1) | — | 5873/5875 | P197 (new), G09 (known) | P197's re-enable case now driven in one step; killed |
| Code (40b30bca) | Astra, Neon | FAIL, PASS | 2, 0 | M1 `segments: []` for a Run refused at Validate/Plan (main had the same gap in its `plan` row); M2 an abort while a restart configures recorded a row for a segment that delivered nothing — first floored at `started` (re-check: Opus PASS m1, Neon FAIL, four paths where `started` never runs), then at booking (`last_started`); Opus + Neon re-check PASS |

Mechanism: #145 is `mech:per-run-list-unbounded` (fifth; design note 55's family). The S2.11 FAILs were test-only (a tie and a held clock), not strikes; they led to the owner's 2-FAIL cap change (`5b90e039`).

## Owner decisions
See the record directory's `owner-decisions.md`: O1 (UHD's `plan` row becomes the RM-42-bounded `segments` section), O2 revised (shared fields take MockRadio's names and shapes; UHD adds `ticks_per_sample`), O3 and O6 (three zero-sample cases stated in RM-43, kept out of parity), O4 and O5 (S2.11 fixed as an exception to the cap), O7 (an issue to align both Providers on "a segment that delivered no sample has no row" before the v4.0 freeze), O8 (MR-27 states no restart-row rule; the rows stay as before #145).

## Mutation rows
New: I145-1 … I145-30 (some numbers unused or dropped as equivalent, with the reason in the plan). Retired: J49 (replaced by I145-17), P503 (by I145-10). Re-anchored: J51, P357, P172, N47S4-39, N47S4-42, N113-1, N55A-68 and S1's set. The any-End floor row was dropped as equivalent (a non-abort end's cut is unchanged by a floor of 0).

## Left for later
- O7's alignment issue (filed at landing).
- `PendingReport.joined` and the clock registry scan (filed at landing as their own issues).
