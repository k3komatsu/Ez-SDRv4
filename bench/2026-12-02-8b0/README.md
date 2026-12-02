# 2026-12-02: 8b sync_check S3 and S6 in two reference topologies (OctoClock-G star, #2 → #1 chain)

Code `ba1af1d7`, `sync_check` built at that commit. Conditions: [conditions.json](conditions.json). Rows: [results/sync_check.jsonl](results/sync_check.jsonl). Raw logs: [raw.txt](raw.txt). The transmitter was a third device, an X310 (34AF695) at 192.168.40.35 (UBX, internal reference); its FPGA image was raised to UHD 4.10's for the session and written back to UHD 4.7's at the end (owner).

| Stage | Result |
|---|---|
| E-1 S3 `--star` (OctoClock-G, 50 cm SMA) ×10 | 10 PASS: `source0=external`, `ref_locked=1,1`, lock0 46–165 ms, lock1 40–112 ms, attempts 1, `tnow_delta` 0; **all 60 increments exactly 200 000 000** (day 1's chain: up to 20 ticks off in 4 of 20 runs) |
| level (RX gain 20 dB) | floor rms 0.00043 (#1) / 0.00049 (#2); signal 26× / 30× the floor, peak ≤ 0.056; at RX gain 0 dB only 3.4× / 4.4×, so S6 ran at `--gain 20` (owner) |
| E-1 S6 `--star` ×10 | `lag_ticks=0` in 10/10 (peak −0.1 dB, second peak −2.7 dB: the neighbouring sample of a 50 MS/s PN taken at 200 MS/s, INFERRED) |
| E-2 S6 chain (#2 → #1) ×10 | `lag_ticks` −2 in 8, +3 in 1 (run 5, `ref_locked=0,1`), −10 in 1 (run 6). Not interpreted here: the design (F1, Fable M2) expected 20-tick jumps on the 10 MHz capture grid; the observed jumps are +5 and −8 ticks from −2 |

What this records: in the distributor topology with equal 50 cm cables the two receivers sample one signal on the same tick in every open; in the daisy chain the usual offset is −2 ticks (10 ns), with occasional other values. Decisions it feeds: F1's KL text (owner) and the coherence declaration of a later step.
