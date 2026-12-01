# 2026-11-30 / 12-01: 8b's sync_check stages S0–S5b and H3 (tx_packet_probe)

Code `2a1e3d78`, no transmit. Conditions: [conditions.json](conditions.json). Rows: [results/sync_check.jsonl](results/sync_check.jsonl) (S and H3 lines). Raw logs: [raw.txt](raw.txt).

| Stage | Result |
|---|---|
| S0 probe (10 per board) | 20 PASS; `ref_locked` mixed on both boards (#2 3 of 10 true, #1 5 of 10): `sync_check.c` reads it once right after open with no wait, so S0's `ref_locked` is not a lock check; S3 is |
| S3 (10) | 10 PASS; lock 45–123 ms, attempts 1, `tnow_delta` 0, no missed edge; `incr0`/`incr1` exactly 200 000 000 in 9 runs, run 4 off by 2–20 ticks |
| S4b (10) | 10 REFUSED: "no PPS edge on h1 (after 3 attempts)", with `--pps-out off` |
| S4c (10) | 10 PASS; `incr0`/`incr1` exact in 7 runs, runs 1, 2 and 4 off by up to 20 ticks |
| S5a (10) | INFO: after the source reopens, the follower loses lock 577–583 ms later and relocks in 31–3279 ms (median ~84 ms; 1434, 1688 and 3279 ms in three runs) |
| S5b (10) | INFO: the follower opened first opens fine with `ref_locked=0` |
| H3, before the board move | `max_num_samps` 1996 at every rate, 1 and 2 channels, send and receive (#1 slot B empty: UHD still reports a second channel) |
| H3, after the board move (#1 OBX + UBX) | the same 1996 everywhere |

Decisions it fed:
- 8b-3: whether to add item 6 is decided from these increments (exact in most runs, a few off by up to 20 ticks = 0.1 µs at 200 MHz; not interpreted here).
- 8b-4: S4b (no PPS edge without a PPS out), S4c, S5a (lock lost ~580 ms after the source reopens, relock up to 3.3 s) and S5b (a follower opened first is not locked) are the inputs for the open order and its KL.
- H3: 1996 samples per packet does not depend on rate, channel count or daughterboard on this host (MTU 9000, frame 8000 B).
