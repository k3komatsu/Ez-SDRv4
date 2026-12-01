# 2026-11-30 / 12-01: the record suite on #2 UBX, #1 OBX, and #1 OBX + UBX (two channels)

Code `2a1e3d78`, unloaded (`load: none`), reference internal, 1 GHz, TX gain 0 dB, 30 dB loopbacks. Conditions: [conditions.json](conditions.json). Rows: [results/](results/). Raw logs: [raw.txt](raw.txt). Placed in `crates/ezsdr-radio/measurements/` (`2026-11-30-347D541-a-ubx.json`, `2026-11-30-347D545-a-obx.json`, `2026-11-30-347D545-a-obx+b-ubx.json`); `cargo test -p ezsdr-acceptance --test measurements` passes with all three.

| Record | Board, layout | Time | Result |
|---|---|---|---|
| `143049811162924` | #2 (347D541), slot A UBX, 1 channel | 11-30 14:30–15:06 | PASS; one UR-7 retry 1 (internal PLL lock), rescued |
| `155219469044757` | #1 (347D545), slot A OBX, 1 channel | 11-30 15:52–16:27 | PASS |
| `134447059796177` | #1, slot A OBX + slot B UBX (moved from #2), 2 channels | 12-01 13:44–14:57 | PASS |

| Quantity | #2 UBX | #1 OBX | #1 OBX + UBX |
|---|---|---|---|
| receive / transmit throughput, one stream | 10–200 MS/s all Success | the same | the same |
| two streams (grouped, split, mixed) | — | — | all Success up to 1.2 GB/s (mixed 200 + 100 MS/s); 2 × 200 MS/s (1.6 GB/s) refused at Validate by RM-32 (one link carries 1.25 GB/s), receive and transmit |
| command lead ladder (tx 1 MS/s, 100 trials) | ≤ 2 ms ProviderFailure 100; 3 ms 84 Success; 5, 10 ms 100 | the same (3 ms 84) | 3 ms 79; 5, 10 ms 100 |
| receive start lead | restart-retune 3 ms ProviderFailure 100; every other rung 100/100 (with and without TX) | the same | the same |
| overflow restart after resume, max | 73.5 ms | 73.4 ms | 75.0 ms |
| duplex at the measured limits (60 s) | Success, no link drop | Success, no link drop | Success, no overflow or underflow; 22 DataLink drops on link 0 |

Review notes given to `place_measurement.py --reviewed` (the owner approved placing with a note, 2026-12-01):
- #2: read all 55 observations. Every throughput stage Success. The ladders' low rungs (command lead ≤ 3 ms, restart-retune 3 ms) fail as the method expects below the Provider's floor; not a fault.
- #1 1 channel: read all 55; the same shape as #2.
- #1 2 channels: read all 107. Every stage Success except the four 1.6 GB/s stages, which Validate refuses by design (RM-32). The duplex check's 22 DataLink drops are the test's own consumer falling behind on link 0 at 1.2 GB/s receive + transmit; the device reported no overflow or underflow.

Notes:
- A first 2-channel run (12-01 11:57, `115748806901329`) was stopped at 12:20 by the owner's decision: another project's simulation took the host to load ~10 from 12:13, during the 2-channel receive throughput. It is not placed; its partial and an ABORTED note are in the raw archive.
- In the placed run, the 1-minute load was 2.3–3.8 from 13:44 to 13:57 (an rsync to another host on the general NIC, ~12 % CPU, and the record's own start), then 0.05–1.9. That window covers the raw probe and lead groups, not the throughput groups.
- The attenuator model is not recorded.

Decisions it fed:
- D13: the first 2-channel record (OBX + UBX on one X310); the profile comparison passes for all three layouts.
- The 2-channel capacity on this host is 1.2 GB/s each way; 1.6 GB/s is refused before any device call (RM-32), as designed.
- Open for the owner: the duplex check's DataLink drops at 1.2 GB/s (test consumer), whether it needs a test-side fix.
