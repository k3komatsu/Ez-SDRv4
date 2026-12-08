# Phase 10 D2 — reviews and dispositions (orchestrator, 2026-12-06 to 12-08)

The stage: a SampleClock's owner is typed (a Provider stream or a component out port), the `OMITTED` flag and the `Omitted` gap cause, a component's output clock (TM-13f), and Python's refusal of an all-`Omitted` capture as one array. Brief and every fix brief: [d2-brief.md](d2-brief.md). Test plan (revision 3): [d2-test-plan.md](d2-test-plan.md). Sol's reviews: [d2-sol-plan-review.md](d2-sol-plan-review.md), [d2-sol-code-review.md](d2-sol-code-review.md). Gate: `d2-gate.json`.

## Counts

| Round | Reviewer | Verdict | Major | Minor |
|---|---|---|---|---|
| test plan rev 1 | Sol 6.2 | FAIL | 8 | 3 groups |
| test plan rev 1 | Gemini 4 Neon | FAIL | 5 | 7 |
| test plan rev 2 re-check | Opus (high) | FAIL | 4 | 6 |
| test plan rev 2 re-check | Gemini 4 Neon | FAIL | 4 | 6 |
| S1 | Opus / Neon | PASS / PASS | 0 / 0 | 3 / 2 |
| S2 | Opus / Neon | PASS / PASS | 0 / 0 | 5 / 5 |
| S3 | Opus / Neon | FAIL / FAIL | 1 / 2 | – |
| S3 fix 1 re-check | Opus / Neon | FAIL / FAIL | 1 (a surviving row) | – |
| S4 | Opus / Neon | PASS / PASS | 0 / 0 | 5 / 4 |
| stage code | Sol 6.2 | FAIL | 2 | 3 |
| stage code | Gemini 4 Neon | PASS | 0 | 4 |
| code fix 1 re-check | Opus / Neon | FAIL / FAIL | 3 / 3 (overlapping) | 5 / 4 |
| code fix 2 re-check | Opus / Neon | PASS / FAIL | 0 / 1 | 3 / 2 |
| code fix 3 re-check | Gemini 4 Neon | PASS | 0 | 3 |

Mechanisms: the stage code review's two majors and the fix re-checks' carry findings (Opus A and B, Neon's cross-clock `at`) are one `mech:pending-provenance-collapsed`: the capture Sink dropped or moved a received DropCarry before the continuity builder classified the gap (at a clock rollover, at a timed capture's start, on a contract change), so a gap a drop may have touched could read `Omitted`. Recorded in [failure-mechanisms.md](../../maintenance/failure-mechanisms.md). S3's major (a port clock's first output block measured from the first input sample) and the rest are a missing test, a stale copy or text (no mechanism).

## Test plan
Revisions 1 and 2: every finding adopted ([d2-plan-dispositions.md](d2-plan-dispositions.md)). Owner decisions (2026-12-06): OD6 (a component output clock's recorded end, and its end at stop), OD14 (a drop carried to an input domain change is a zero-extent gap on the new clock's first block; a drop after the last block at stop is KL-55), OD7 (the Omitted clause; wording shortened by the owner on 2026-12-08 to ` (every gap is Omitted: samples a component left out on purpose)`). Internal, decided on the plan's recommendation: OD1 (schema: exactly one owner), OD3 (KC-15/16 use stream-owned clocks only), OD13 (SC-9's bounded exception for a clock registration on the data thread).

## Sub-steps
- S1–S2, S4: minors adopted (Test lines, §8 rows, readers of `.stream()` that now skip port clocks); not adopted: T3b's PARTIAL_CHANNELS fixture (the builder reads only flags) and the three hand-written gap-qualifier sets (pre-existing; to the Phase 8-end maintenance list).
- S3: the major adopted (a port clock's first output block is measured from the input clock's origin image, SC-13a); KL-55's wording settled by the owner (2026-12-07); PD2-29 made killable. PD2-19/19b not made (no small token edit; T7a's spy pins the behaviour).
- S5: every §3 row of the test plan done or not needed; no row missing.

## Stage code review and fix rounds (decided by the orchestrator under the owner-approved principle B2: loss dominates and is overstated, never hidden)
- **Sol M1** (a drop at a clock replacement charged only to the old map; the new map's gap read `Omitted`): at a `DomainChanged`/`ChannelsChanged` rollover a non-empty carry stays with the outgoing map and is also pushed with the incoming map's first block (SC-30b records it there). `link_dropped` may count one drop in both maps (overstated, accepted).
- **Sol M2, Opus A and B, Neon (round 2)** (a timed capture discarded a carry that could lie inside its window): the carry of the block a capture starts in is kept when the capture's `at`, converted exactly, is earlier than the block's first sample, with or without `GAP_BEFORE` and on any clock; a capture finished by a contract change gets the carry without consuming it. **Listed for the owner:** `hd_10_a_carry_before_a_capture_is_discarded` used to show a drop just inside a timed capture's window vanish; it now records it (the discard case moved to `at` at the block's first sample).
- **Opus C** (two schemas not regenerated) fixed; PD2-37 made killable.
- **Fix round 3 re-check minors:** the Test line's antecedent fixed; rejected: the new test's starting block carries `GAP_BEFORE|OMITTED` (it still failed first for the intended reason) and PD2-40 retargeted rather than a new row (`at_precedes_block` reads no flags).
- **Rejected:** Sol m2 (the reference producer fails on a full `Block` link and drains its input in one step: a test fixture with finite input, D1's detector precedent; a comment says so); Neon round 2 minor 1 (`blocks == 0` against `is_empty()` in the `Omitted` arm: unreachable through any `DataLink`).
- Adopted minors: the reference gate and decimator keep a one-channel input's validity and refuse other shapes; a contiguous block no longer clears an accumulated carry; a first block whose end overflows or that is not host memory registers no port clock; Python's gapless and mixed-cause refusals carry no Omitted clause; doc comments and schemas name TM-13f and RS-40; row names narrowed, rows for `ceil_div` and each fix.

## Mutation
Full lists before the code review 4743/4744; after fix round 1 4748/4751 (the server's schema freeze, PD2-37, G09); after fix round 2 4753/4754 (G09, a known survivor). The gate's run is in `d2-gate.json`.
