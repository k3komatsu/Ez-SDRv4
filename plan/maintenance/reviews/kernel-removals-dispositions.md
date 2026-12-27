# Dispositions: the removals of the pre-freeze review (A8, A9, A10, A18, A19)

Reviews of 2026-12-27 and 28: Opus and Neon on each commit, Neon on the fixes. No hardware run.

## A10, the detached Lease (landed as 2ef61dcf)

Opus PASS (six minor), Neon FAIL (three major, all a stale text or a missing check; no wrong behaviour). All taken: the Manifest diagram's `lease` line, Test lines that named a test which reads no Manifest, the withdrawn ids in `WITHDRAWN`, the orderly mode of a disconnect (row LSE-1), a device loss opened by a gate instead of a 20 ms timer, the error kind of the removed actions.

## A8, A9, A18, A19, the Links, `needs`, the placement words, the arm order

| Finding | Disposition |
|---|---|
| Opus 1 (major): an `ezsdr.arm_order` edge onto the second name of an instance was not honoured | taken; first fixed by expanding the edge |
| Neon re-check 1 (major): that fix armed rightly and cleaned up in the wrong order | the second major on one mechanism, so the design changed: `plan()` orders instances and lists each one's fragments together; arming, stop and cleanup follow one order. Neon's second re-check PASS |
| Opus 2, 3, 4; Neon 1, 2, 3, 5, 6: withdrawn ids, stale texts, the test table | taken |
| Neon 4: `domains_connect` is true for a resource that declares no memory domain | left: `plan()` refuses such a resource before it (MA-10) |
| Neon second re-check, two nits: an unknown name's refusal names the partner's first name; RS-8 does not cite the new test | left |
