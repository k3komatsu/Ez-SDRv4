# 2026-12-07: bench day 1 — #74 (sc16), 8b's remaining items, S4/S5, #122 S4, Q53, the user-facing examples

Code `5e21669f` (`work/n74`, before its landing; T0 at `bcc6e13c` + the n74smoke test). Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/](results). Raw logs: [raw.txt](raw.txt). Procedure: [plan/phase8/bench.md](../../plan/phase8/bench.md), "2026-12-07・12-08 の手順". Step 8 (P10-B10) is recorded in [2026-12-07-p10-b10](../2026-12-07-p10-b10/README.md).

## Results

| Step | Run | Result |
|---|---|---|
| 0 | host, probe, `sync_check probe` | both NICs had reverted (links down): owner applied `bench-host.sh` after `ip link set … up` (`--apply` refuses a link that is administratively down, since its `carrier` reads EINVAL). Probe: #1 OBX, #2 UBX-160 v2, FPGA 39.3, frame 8000 |
| 1 | S3 (chain #2 → #1) ×10 | 10 PASS, `tnow_delta_ns=0`, follower lock 46–225 ms |
| 1 | D2 ×10 | 20 PASS (`external_external` 10, `internal_external` 10), attempts 1, `time_delta_ticks` 0; `internal_external` `incr` 200 000 040 (#1's own 10 MHz against #2's PPS, about 0.2 ppm) |
| 1 | `hw_bundle_receive_two_devices` chain ×10 | 10 PASS; every run `first_block == t0` on both devices |
| 1 | N = 2 server connect | connects and closes; the Manifest's `ezsdr.radio.uhd.device` section has two rows, serials 347D541 and 347D545 as `uhd_find_devices` printed. **Defect**: `ezsdr.radio.uhd.rejected` has `tx_async: UR-2: tx stream 0 is not open on any device` and `stats.tx_errors` = 19 787 in a 2 s Session; the same connect at N = 1 has `tx_errors` 0 and no rejection |
| 2 | bundle distributor (OctoClock-G) ×10 | 10 PASS, `first_block == t0`; `--star` S3 lock check PASS (`ref_locked=1,1`) |
| 3 | S4, 65 536 block | every cell 20/20 Success; restart after resume median 66.6–67.4 ms, max 68.8 ms; 1 MS/s cell median 66.8 ms, max 68.5 ms; every cell under its D5 bound G + w (about 143 ms) |
| 3 | S4, `recv_buff_size=4000000` ×10 | 80/80 Success, one overflow per trial, restart after resume about 53.5 ms (default block). Whether UHD applied the args is not shown in the log (no `n47 buffer` line in this test's output, no UHD warning) |
| 3 | S5 200 MS/s (H0) | 7.5 and 10 ms rungs 100/100 (same and retune); 5 ms 57/100 and 0/100; 3 and 4 ms 0/100 |
| 3 | S5 under H4, 10/100 MS/s | 10 MS/s: every rung 100/100. 100 MS/s same rate: 77, 87, 98, 98, 100 of 100 at 10, 15, 20, 30, 50 ms; retune: 75, 98, 93, 99, 98 |
| 4 | `hw_n74_s3_sc16_receive_grid` (×2) | runs #1 first and stopped there (#2 not reached). 1 MS/s cell PASS (0 off the grid); **200 MS/s cell FAIL**: the capture has `LinkDrop` gaps from about 0.6 ms on, 346–401 of its blocks dropped (results/n74-200msps-gaps.jsonl); the second run, on an idle host, the same |
| 4 | `hw_n74_s2_both_views` | 1 MS/s PASS (0 components differ); **200 MS/s FAIL** the same way (cf32 view: 273 blocks dropped) |
| 5 | `gaps.py` | 100 MS/s: no gap in 1e8 samples. 200 MS/s: 2 150 000 of 202 150 000 samples (1.1 %) lost as link-drop gaps, clustered |
| 5 | `sweep.py` (#122 S4 item 1) | 8 `ezsdr.run` in 102 s wall (about 12.7 s each, of which the Run is 2.1 s: the rest is the server's start in the image and the device's open, INFERRED from the Manifests' transitions); Spec hashes equal to the Mock's; no KL-1 lock failure |
| 5 | #122 S4 item 2 | **not refused**: with a Session holding #1, `ezsdr.run` opened the same device and completed; the Session ended `Stopped { policy DEVICE_LOST }`; UHD printed `Control operation timed out waiting for ACK` → #1 power-cycled |
| 5 | #122 S4 item 3 | a second `ezsdr.run` with the first result open ran; the first stayed readable |
| 5 | Q53 (10 × 60 s per rate and mode) | 200 MS/s **FAIL**: baseline a lost 199 018 000 samples (0.17 %, every repetition), churn b 2 712 498 000 (2.3 %). 100 MS/s PASS: a 0 samples in captures (700 link drops outside them), b 36 000 |
| 6 | T0 → T1 → B6, #1 | T1 PASS: pre-S3 mean −40.279 dB (spread 0.007), worst difference 0.005 dB; B6 PASS |
| 6 | T0 → T1 → B6, #2 | T1 PASS: pre-S3 mean −38.717 dB (spread 0.014), worst difference 0.017 dB; B6 PASS |
| 7 | `timed_loopback.py` | peak index 44 in all 10 repetitions, spread 0 |
| 7 | `simulation_then_hardware.py` (0–12 dB) | delay 44; loop gain −36.35 → −24.54 dB, 3 dB per 3 dB; 100 dB refused `RM-8: 100 is outside 0..31.5`. The printed SNR stays 1.3–1.5 dB at every gain (to be read: the example's estimate) |
| 7 | `ofdm_ber.py` (0–12 dB) | BER 0 at every gain (124 800 bits each), Es/N0 18.9–30.5 dB; no "no frame found". The BER fall with gain is not visible at these levels |

## What it settles and what it opens

- VERIFIED (X300 #1/#2, UHD 4.10): D2 at N = 1 with an external PPS; two-device receive from one `start(T0)` on both topologies; `rx_start_lead_ns` 10 ms at 200 MS/s on an idle host; #74 S3's transmit level equals the pre-S3 build's within 0.02 dB on OBX and UBX; B6 under S3.
- #74's landing condition D8 is short of its 200 MS/s receive cells (step 4). The 1 MS/s cells and the transmit cells pass.
- Opened, to be filed and decided after the bench: the N = 2 `tx_async` rejection loop; a second process opening a held X300 is not refused and takes the device from the Session (E8's premise refuted); Q53's 200 MS/s FAIL; under H4 a 100 MS/s restart needs more than 10 ms (KL-15).

## Diagnostic the same day (13:07–13:09): the 200 MS/s capture gaps are older than #74

The same receive through the pre-S3 build (T0's tree `bcc6e13c` + an uncommitted test `hw_diag_capture_gaps_pre_s3`, `receive_spec` with the bench profile, 1 000 000 samples, 3 trials per rate; log `hw_diag_capture_gaps_pre_s3.36.log` in the raw archive `2026-12-07-day2`, [raw.txt](../2026-12-07-8c-probe/raw.txt)):

| Rate | Gaps | Link-dropped blocks | Overflows |
|---|---|---|---|
| 1 MS/s | 0, 0, 0 | 0, 0, 0 | 0 |
| 100 MS/s | 0, 0, 0 | 0, 0, 0 | 0 |
| 200 MS/s | 189, 391, 189 | 322, 628, 349 | 0 |

The S3 build dropped 346–401 blocks in step 4: the same range. The 200 MS/s cells of R fail on the test's capture path, which cannot keep up at 200 MS/s before #74 as after it; they say nothing about #74's views.

## D8 rerun the same day (16:53–16:57): R and S2 with link drops accepted at 200 MS/s

Code `773c44ab` (`work/n74`: the 200 MS/s cells accept `LinkDrop` gaps that carry link drops and judge the samples that arrived, owner 2026-12-07), receive only, X300 #1 and #2 as above. Rows (made by script from the logs): [results/d8-rerun.jsonl](results/d8-rerun.jsonl). Raw logs: the asset `2026-12-07-d8.tar.xz` of the same release ([raw.txt](raw.txt)). The S2 diagnostic runs (`.36.2`–`.36.4`) used a temporary print of each capture's continuity map and a temporary environment variable for the 200 MS/s sample count, both reverted afterwards.

| Test | Board | 1 MS/s | 200 MS/s |
|---|---|---|---|
| `hw_n74_s3_sc16_receive_grid` | #1 | PASS: 2 000 000 components, 0 off the grid, no gap | PASS: 0 off the grid; 282 gaps, 826 000 samples dropped, all link drops; first sample at the requested index |
| `hw_n74_s3_sc16_receive_grid` | #2 | PASS: 0 off the grid, no gap | PASS: 0 off the grid; 204 gaps, 632 000 samples dropped, all link drops |
| `hw_n74_s2_both_views` ×4 | #1 | PASS ×4: 1 000 000 samples compared, 0 components differ | FAIL ×4: 0 samples compared |

The 200 MS/s S2 captures do not overlap: the cf32 capture spans receive ticks 0–1 694 000, 0–1 988 000 and 0–34 570 000 (n = 1 000 000, 1 000 000, 20 000 000), the sc16 capture 2 226 000–3 500 000, 2 660 000–4 058 000 and 68 962 000–93 012 000; the second output's link drops nearly every block until the first capture has ended (link drops 1 277 / 1 340 on the first run). A longer capture does not make them overlap.

Decision (owner, 2026-12-07): S2's 200 MS/s cell is recorded (each capture's span, `N74 S2 SPAN`), not judged. The two views' equality is the 1 MS/s cell's (PASS) and the 200 MS/s values' grid is R's (PASS on both boards); the cf32 view is made from the same codes by the same per-block step at every rate. With this, D8's receive cells are met. That a second output at 200 MS/s captures nothing until the first capture ends is the capture path's limit, recorded under #141 (Q53).
