# 2026-12-10: P10-B10 on main — the responder answers a PING on the #1 loopback

Code `15171960` (main, with Phase 10 landed). Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/b10.jsonl](results/b10.jsonl). Raw logs: [raw.txt](raw.txt). #1 slot A OBX loopback through 30 dB, owner confirmed before the first transmit.

| Turnaround | Trials | Result |
|---|---|---|
| 20 ms | 10 | PASS; every trial `timing_error_samples=0`, `booking=on_time`, loopback delay 44 samples |
| 10 ms | 10 | PASS; the same |
| 14 ms | 10 | PASS; the same |
| 50 ms | 10 | PASS; the same |

40 of 40 trials on time with timing error 0 (the 2026-12-07 first run's apparent −9 040 came from the DC-offset correction, [2026-12-07-p10-b10](../2026-12-07-p10-b10/README.md)). This is the hardware test that Phase 10's exit lists ([plan/phase10/00-overview.md](../../plan/phase10/00-overview.md) §3).
