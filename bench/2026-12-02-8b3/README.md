# 2026-12-02: 8b-3 D1 — the Module's one-PPS-edge time setting on two X300s (first hardware run)

Code `33154920` (branch `work/8b3`, before its landing). Conditions: [conditions.json](conditions.json). Rows: [results/d1.jsonl](results/d1.jsonl). Raw logs: [raw.txt](raw.txt). No transmit.

| Run | Result |
|---|---|
| D1 distributor (OctoClock-G) ×10 | 10 PASS: attempts 1, `time_delta_ticks` 0, `compare_ticks` 0, two distinct serials, each count inside its host-time window, set-edge bracket about 2.8 ms |
| D1 chain (#2 → #1) ×10 | 10 PASS, the same; three runs saw the set edge 9–24 s after the open (the follower's lock wait) |
| negative control: #1 PPS IN unplugged | `VERDICT d1 FAIL UR-7: the devices did not take one PPS edge after 3 attempts: device 1: no PPS edge by the check (its last_pps stayed 18081172227)` in about 11 s |
| PPS replugged | PASS |

What it settles (VERIFIED on X300 #1/#2, UHD 4.10): the procedure (far preset, arm 0, one edge, the per-device `time_now` check) passes on both topologies on the first attempt; a follower without PPS is refused naming device 1; a real X300 without PPS keeps a stale non-zero `last_pps`, as 3a's review expected. Still INFERRED: D2 (N = 1 with an external PPS) was not run.
