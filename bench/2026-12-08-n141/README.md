# 2026-12-08: #141 re-measure on `main` 651f7dbf (S3 grid, S2 two views, Q53 at 200 MS/s) — no transmit

Build `main` `651f7dbf` (#141 stages 1 and 2). Boards #1 (X300 347D545, OBX slot A, 192.168.40.36) and #2 (X300 347D541, UBX slot A, 192.168.47.37), each slot A TX/RX -> 30 dB -> RX2, OctoClock-G on both; nothing transmitted. Procedure and the reading rules fixed before the run: [plan/phase8/bench.md](../../plan/phase8/bench.md), "3 日目 12-08", step 1. Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/](results). Raw logs: [raw.txt](raw.txt). Run 08:33-08:57.

## Results

| Item | Result |
|---|---|
| S3 `hw_n74_s3_sc16_receive_grid`, first attempt, #1 and #2 one board each | both **panicked** in 0.00 s: `EZSDR_UHD_ARGS1 names a board: the D8 receive smoke runs on both X300s` (hardware.rs:193). No board was opened; the test needs both boards in one run |
| S3 rerun as a pair (`EZSDR_UHD_ARGS1=addr=192.168.47.37`) | **PASS** on both boards, 35.3 s. 1 MS/s: 2 000 000 components, 0 off the grid, 0 gaps, first index 0 (#1 1 586 018 nonzero, #2 1 604 094). 200 MS/s: 0 off the grid, **#1 52 gaps, 146 000 samples dropped; #2 108 gaps, 296 000 samples dropped** (12-07: 282 and 204 gaps) |
| S2 `hw_n74_s2_both_views` ×4, #1 | 1 MS/s **PASS** in 4/4: 1 000 000 samples compared, 0 components differ, sizes ok, continuity equal. 200 MS/s (recorded, not judged): in 4/4 both views' first tick is 0 (overlap from tick 0), 0 mismatches in the compared samples; but the views are not the same stream's same samples throughout: cf32 span ends 1 836 000–2 064 000 with 147–196 gaps, sc16 span ends 2 044 000–2 382 000 with 26–29 gaps; compared 306 000–390 000 of 1 000 000 |
| Q53 200 MS/s, mode a (baseline), 10 reps × 60 s | **0 inside-capture drops in 10/10** (`link_dropped_samples` 0; 41 captures in all). `link_drop_gaps` was 0–1077 per rep, all of them the Run's links' drops in the Manifest (`manifest_link_drops` equal to it in every rep: 2 080 in all, 7 reps of 10), none inside a capture |
| Q53 200 MS/s, mode b (churn), 10 reps × 60 s | 0 inside-capture drops in **9/10**; rep 6: **1 inside-capture gap, 50 000 samples** (113 `link_drop_gaps` = 1 + 112 manifest drops); 716 captures in all. Per-rep fraction `link_dropped_samples / (captures × n + link_dropped_samples)`: 6.1e-6 in rep 6, 0 elsewhere; over the 716 captures 6.5e-7. **VERDICT q53 rate=200000000 PASS** (the script's rule, fixed before the run: b <= a on `link_drop_gaps` including the Manifest's drops, b == 0 when a == 0; see Reading) |

## Reading

- VERIFIED (these logs; 200 MS/s, 1 channel, #1 OBX over 10 GbE, 1 GiB capture memory, build 651f7dbf): the 12-07 inside-capture loss of 3.57 % (a and b, from `link_dropped_samples`) is gone: 0 in 10/10 (a) and 9/10 (b), and 50 000 samples (6e-6 of rep 6) in the one b rep that lost any. Sample counts of the other cells are in [results/q53.jsonl](results/q53.jsonl).
- VERIFIED: S3's sc16 receive grid passes on both boards at 1 MS/s (complete, at the requested index) and at 200 MS/s (link drops only, every component on the grid). The 200 MS/s cell has fewer gaps than 12-07 (52 against 282 on #1, 108 against 204 on #2): one run per board each, so the size of the change is not established.
- VERIFIED: S2's two captures now overlap from tick 0 at 200 MS/s in 4/4 (12-07: they did not overlap), and the compared samples agree (0 mismatches). Not established: the views still lose different amounts at 200 MS/s (cf32 147–196 gaps, sc16 26–29), so "the same stream seen twice" holds for what both received, not for the whole span; the test does not judge this rate.
- Mode a's verdict arithmetic: the PASS rule is `b <= a` on `link_drop_gaps`, which includes the Manifest's link drops (2 080 for a against 113 for b over the 10 reps; a is not 0, so the b == 0 clause did not apply), so the PASS does not by itself say b's one inside-capture gap is acceptable; whether 50 000 samples in one of 10 b reps closes #141 is for the owner.
- INFERRED: the improvement comes from the shorter per-block work of stage 1 (bench.md: about 4 µs per sc16 block against a 10 µs budget); no per-block timing was measured here. The manifest drops in a (7 of 10 reps, none in b except rep 6) are outside the captures and happen with the captures read one by one; their cause was not examined. One repetition per cell of the 12-07 comparison; load on the host was low (load average <= 1.16 at the three checks).
- Not covered: 100 MS/s (Q53 ran `--rates 200e6` only), two-channel or two-device captures, other hosts.

## Decisions it feeds

- #141's closure (the inside-capture drop at 200 MS/s) is the owner's decision; this record gives the numbers above.
- The first S3 attempt's panic is a procedure slip (single-board invocation), not a defect: `plan/phase8/bench.md` already says "2 台が要る（1 台だと開く前に panic）".
