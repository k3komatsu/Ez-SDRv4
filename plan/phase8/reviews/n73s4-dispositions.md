# #73 S4 — disposition of every finding

---- sol-s4-dispositions.md

# #73 S4 — Sol code review dispositions (sol-s4.md); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| Y1 | major: a multi-channel `result()`/`pieces()` allocates the de-interleaved output after the destructive `read`; a `MemoryError` there loses the capture. | Fix: allocate every output array before sending `read` (keep the current layout), fill after; a test that fails the second allocation and then retries successfully (the bytes still held). |
| Y2 | major: the over-cap refusal sends `status` before raising. | Fix: check the size from the connected stream membership before any frame; the test asserts an empty trace on the retained `rx`. |
| Y3 | major: `Session.capture_memory` is assignable, defeating the pre-send check. | Fix: a read-only property; a test that assignment raises. |
| Y4 | minor: `pieces()` is quadratic in the number of valid segments. | Fix: one ordered pass per channel; no timing test (a unit test on a many-piece map for correctness only). |
| Y5 | minor: cap tests only on stream 0 with equal memberships; Q50 checks one recorder. | Fix: an asymmetric layout at the cap on stream 1; Q50 with two recorder feeds checking both modes start at the aligned instant (keep the one-recorder mixed-queue test). |
| Y6 | minor: Δ5 weakened `Session.read`'s byte check. | Fix: compare the file read's hash with its `ArtifactRef.hash`. |
| Y7 | minor: EA-16/17/17a/17b text mismatches (constructor, `None` omission, "held until evicted" for memory only, stale "no named test", duplicated legacy rules). | Fix the text in rule format; Q44's note qualified per SC-31c. |
Re-check: Terra alone (not a risky step).

## Terra's re-check (n73s4-reviews.md); decided by the orchestrator
- Y4 (still quadratic: `setdefault` re-sorted per piece) — fixed: one ordered pass per channel (`_Validity`).
- Rows N73S4-25/26 bypassed the mocked allocation — fixed: each mutant moves the output allocation after the `read`; the retry then finds the capture `not_held`.
- Q44's note in note 53 — qualified per SC-31c by the orchestrator.
Minor-only; no further re-check.

## Owner text decisions (2026-12-04)
- The pre-send refusal (EA-17): the implementer's draft, in the server `not_held` text's shape; counts written "1 chunk" / "k chunks" (and samples, channels) as the server writes them (found by the orchestrator when the text was put to the owner; row N73S4-30; the test pins the four refused texts in full).
- KL-5 (memory captures may fall behind at high rates, INFERRED), KL-21 (`CaptureGap`, `partial`, `pieces`), KL-22 (`Piece.start`), KL-52 (memory by default; `connect(capture_memory=…)`; `keep=True`): as put to the owner, one at a time.
