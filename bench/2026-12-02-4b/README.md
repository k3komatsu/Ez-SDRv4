# 2026-12-02: day 2 of the Phase 8 bench on #1 — S4 with 65 536-sample blocks, TXP B3, S4/S9 under H4

Code `ba1af1d7` (`<COMMIT2>`: the first hardware run through 8b-2's `Bundle`), #1 in state B. Conditions: [conditions.json](conditions.json). Rows: [results/](results) (`decisions.tsv`, `trials.jsonl`, `verdicts.tsv` from `bench_extract.py`; `b3.jsonl` and `b3a-sched.tsv` from the B3 lines and the sampler). Raw logs: [raw.txt](raw.txt).

| Item | Result |
|---|---|
| (C) S4, 65 536-sample blocks, H0, 20 trials per cell | every cell 20/20. Median restart-after-resume: 1 MS/s 157.8 ms (max 158.9), 10 MS/s 78.1, 25 MS/s 70.0, 50–200 MS/s 66.6–68.5 ms. Against day 1's default block (`2a1e3d78`, 74.0 / 69.3 / 68.6 / 68.2–68.9 ms) the rise is about one block's duration (65.5 / 6.6 / 2.6 ms) — the late overflow read KL-15 names. **The 1 MS/s cell exceeds 140 ms** (D5's bound: owner) |
| (A1) B3a: S2 duplex rx 100 + tx 100 MS/s, 3 × 60 s, `/proc` sampler | RX_OVERFLOW 0 in 3/3; one TX underflow at 22.4 s in trial 1 (counted, not a failure); every uhd-tx thread SCHED_RR (policy 2, rtprio 50); uhd-rx and uhd-control at policy 0 |
| (A2) B3b `hw_txp_b3_concurrent` | `VERDICT b3 PASS trials=3/3`: 28 RX restarts per trial all Success, overflow/rejected/late/start-lead-short/time-error 0, `min_rx_fraction` 0.987, Stop → TX end 0.52–1.03 ms, tx_policy 2 |
| (B) S4 under H4 | 1–100 MS/s cells 20/20, medians 91–95 ms, max 118 ms (25 MS/s): at or below 140 ms. 200 MS/s INCONCLUSIVE (no complete trial: the receive cannot keep up under the load, as bench.md allowed) |
| (B) S9 under H4 | target B cells 20/20 pass. Target A: same 10 MS/s 13 pass / 7 FAIL, same 100 MS/s 11 / 9, retune 19 / 1 each. Every FAIL: the successor's first block is late and carries GAP_BEFORE, LATE_COMMAND (the test names the stop-at-the-cut fallback). Day 1 (H0) was 20/20 in every cell |

Correction (2026-12-03, overflow_restart): the restart-after-resume values of (C) were estimated from the capture's first sample plus the configured delay before the stall and the stall's length, not from the reader's resume, so each is about one block high and none is comparable with RM-17's bound G + w (design 07 RM-17, design 18 UR-34). The tools now read the resume instant the Provider records; the next bench re-run replaces these numbers.

Decisions it feeds (not taken here; values unchanged on the day): `overflow_restart_gap_ns` and KL-15 for a 65 536-sample block at 1 MS/s (owner); S9 under load (orchestrator, then owner if a user-visible limit); KL-5's rewrite from B3 (owner).
