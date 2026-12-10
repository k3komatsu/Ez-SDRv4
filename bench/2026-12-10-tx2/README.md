# 2026-12-10: TX2 — two X300s transmit at one device time, judged on one receiver

Code `15171960` (main; the tests landed with TX2 in `554c0eb3`). Design, wiring rules and verdict: [tx2-design](../../plan/phase8b/reviews/tx2-design.md). Conditions (parts, wiring, reference, calibration): [conditions.json](conditions.json). Rows (made by script from the logs): [results/tx2ref.jsonl](results/tx2ref.jsonl), [results/tx2.jsonl](results/tx2.jsonl). Raw logs: [raw.txt](raw.txt).

Device 0 = #2 (UBX-160 v2, slot A: code A and the receiver), device 1 = #1 (OBX, slot A: code B). Each TX/RX through its own 30 dB into a resistive combiner (ZFRSC-183-S+), 30 dB after it into #2's RX2 (no 20 dB part on hand; the design's rule, branch ≥ 30 and branch + common ≥ 48 dB, holds: worst case −40 dBm at RX2). TX gain 0 dB, 1 GHz. Units below: root ticks at 200 MHz (1 tick = 5 ns).

## Reference runs (code A only)

- RX gain 0 (series `tx2`): 1 MS/s 5/5 PASS (loop 8878.12, peak 33 dB over the noise correlation); 100 MS/s 0/5: code A not located, peak 16–19 dB, under the detector's threshold. The common pad being 30 dB, not 20, cost the 10 dB. Owner: RX gain 20 dB for this wiring.
- RX gain 20 (series `tx2g20`): 10/10 PASS; 1 MS/s loop 8878.12 (44.4 samples, the 2026-12-07 own loop), peak 52 dB; 100 MS/s loop 178.53–178.56, peak 35 dB.
- Branch (series `tx2branch`, #2 driving branch b, combiner input 1 terminated): 5/5 PASS, loops 178.50–178.56; branch = 178.53 − 178.53 = 0.00 (equal 50 cm cables).
- Calibration passed to the judged runs: ref_A 8878.12 (h 0) at 1 MS/s, 178.53 (h 0.015) at 100 MS/s; branch 0; U_cal 0.8 (U_branch 0.5 floor, U_leak 0.3 INFERRED; the leak control was not run).

## Judged runs (both devices, codes A and B)

| Reference | Rate | Trials | Verdict | Δ at the ports | U |
|---|---|---|---|---|---|
| OctoClock-G to both (distributor) | 1 MS/s | 10 | 10 PASS | 3.12 every trial | 23.93 |
| | 100 MS/s | 10 | 10 PASS | 0.00–0.06 | 1.00–1.12 |
| #2 → #1 (chain) | 1 MS/s | 10 | 10 PASS | 0.00 or −3.12 | 23.93–27.05 |
| | 100 MS/s | 10 | 10 PASS | 2.09–2.16 | 1.00–1.06 |

- At 1 MS/s Δ is far inside one sample (200 ticks); its 3.12 equals the cross-code term the judge adds to U.
- At 100 MS/s the distributor aligns the two ports within 0.06 tick (0.3 ns); the chain leaves #1 about 2.1 ticks (10.5 ns) late, steady over 10 connects. INFERRED: #1 lags by the REF/PPS cable and #2's output stage, which the chain adds and the distributor does not.
- Every judged run checked both devices' time (`next_pps`, `time_delta_ticks` 0, one attempt) and the front ends before sending.
