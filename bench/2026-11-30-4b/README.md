# 2026-11-30: C7, S4 and S9 on #2 UBX and #1 OBX (stage 4b)

Code `2a1e3d78`, unloaded (H0), reference internal, 1 GHz, TX gain 0 dB, slot A only, 30 dB loopbacks. Conditions: [conditions.json](conditions.json). Rows: [results/](results/) (`verdicts.tsv`, `decisions.tsv`, `trials.jsonl`). Raw logs: [raw.txt](raw.txt).

| Item | #2 UBX (347D541) | #1 OBX (347D545) |
|---|---|---|
| C7 (late start, starved, storm; 13 cells) | 13 PASS (contract) | 13 PASS (contract) |
| S4 overflow gap, restart after resume (8 cells × 20) | all met; 67.5–74.5 ms; max 74.48 ms at 1 MS/s, stall 20 s | all met; 67.7–74.6 ms; max 74.64 ms at 1 MS/s, stall 20 s |
| S4 D5 bound (140 ms) | at or below (75 ms whole) | at or below (75 ms whole) |
| S9 restart booked after an overflow (8 cells × 20) | 160 pass, 0 FAIL, 0 inconclusive | 160 pass, 0 FAIL, 0 inconclusive |

Notes:
- The restart gap is flat across rates and stall lengths (~68 ms) and ~74 ms at 1 MS/s; both boards agree within 0.2 ms.

Decisions it fed:
- `overflow_restart_gap_ns` (140 ms) holds with margin on both boards; whether to lower it toward the measured ~75 ms is an owner question (not changed this day).
- S9: no FAIL, so no cut-time stop fallback is needed.
