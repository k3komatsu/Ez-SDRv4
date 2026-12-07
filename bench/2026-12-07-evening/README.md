# 2026-12-07 evening: 8c lease 0.1 s (same vs fresh process, then the cause), B3 long runs, P10-B10 rerun with tones

#1 only transmits (OBX, 1 GHz, 30 dB loopback; owner's attenuator confirmation 18:06). Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/](results). Raw logs: [raw.txt](raw.txt). The items of the procedure's next day that the unchanged wiring allows ([plan/phase8/bench.md](../../plan/phase8/bench.md)); steps 4 and 6 wait for the next bench day.

| Item | Runs | Result |
|---|---|---|
| 5b, 0.1 s lease, depth 2, length 4096 tiled, 200 MS/s, 30 s | one process, 3 trials | **FAIL**: trial 1 clean, trials 2 and 3 had 7 and 6 underflows; no starvation (slack at least 94.5 ms), every STOP confirmed |
| | 3 processes, 1 trial each | PASS ×3: no underflow |
| 5, B3 long, length 2 tiled to 4096 words, 200 MS/s, 300 s | continuous ×5 | PASS 5/5: no underflow, late, sequence or queue-full event; every STOP confirmed by its EOB ACK |
| | lease (depth 2, 1 s) ×5 | PASS 5/5: slack at least 994.5 ms, top-up interval at most 1.305 s, every STOP confirmed |
| P10-B10 rerun (`e9f0a45e`: PING and PONG as tones at +fs/8) | turnaround 20 ms (asserted), 10, 14, 50 ms; 10 trials each | **PASS**, 40/40: loopback delay 44 samples, timing error 0 samples, booking `on_time` in every trial |

Reading:
- 8c lease: the underflows of the day's step 3 at `--lease-s 0.1` (trials 2–3 only) recur in one process and do not appear when each trial is a fresh process. 5c and 5d below find the cause.
- B3 long: the Replay plays a tiled short waveform at 200 MS/s for 300 s without a TX event, continuous and in 1 s leases (5 trials each, #1 only, VERIFIED for these conditions).
- P10-B10: with tones the PONG's energy begins exactly at its target plus the loopback delay; the earlier FAIL ([2026-12-07-p10-b10](../2026-12-07-p10-b10/README.md)) was the test's constant waveforms against the receive DC-offset correction. `REACTION_BOUND_NS` and `PONG_TOLERANCE_SAMPLES` held at 10, 14, 20 and 50 ms.

## 5c and 5d (19:12–19:34): a lease's STOP makes the next timed play start at once

Same process, 3 trials of 30 s, 0.1 s lease and depth 2 unless stated; owner's attenuator confirmations 19:12 and 19:28. "First underflow" is the first `UNDERFLOW` of trials 2 and 3 after the trial's `LEASE_START`, against the device time at which its commands were issued (`dev_ticks_at_issue`) and its start tick `T` (= issue + 0.3 s, or + 2 s with `--start-in 2.0`).

| Run | Probe change between trials | Underflows, trials 1/2/3 | First underflow, trials 2 and 3 |
|---|---|---|---|
| C | none (as 5b) | 0 / 8 / 5 | issue + 200.2 ms (T − 99.8 ms) |
| W | `--reuse-wave`: no re-upload | 0 / 6 / 6 | issue + 200.2 ms |
| R | `--reopen-each-trial`: graph made again | 0 / 0 / 0 | the STOP's only |
| G | `--gap-s 10` | 0 / 5 / 7 | issue + 200.2 ms |
| D | `--topup-delay-ms 50`: top-ups 50 ms after the boundary | 0 / 4 / 5 | issue + 200.2 ms; the later ones 51.5–55.3 ms after a nominal boundary, each within 0.35 ms of a top-up's issue |
| F | depth 5, 5 trials | 0 ×5 | the STOP's only |
| L | 1 s lease, `--start-in 2.0` | 0 / 4 / 3 | issue + 2000.2 ms (T + 0.3 ms) |
| K | `--close-burst` after each STOP | 0 / 0 / 0 | the STOP's only; each close burst answered by one EOB ACK |
| K1 | 1 s lease, `--start-in 2.0`, `--close-burst` | 0 / 0 / 0 | the STOP's only |

The same reading on the day's step-3 logs ([2026-12-07-8c-probe](../2026-12-07-8c-probe/README.md), `B3L.log`): at 0.1 s the first underflow of trials 2 and 3 is at issue + 200, 300 and 400 ms for depth 2, 3 and 4, within 0.3 ms.

Reading:
- VERIFIED (X300 #1, UHD 4.10, FPGA 39.3, these conditions): after a lease trial ends with a STOP, the next play's timed first command in the same graph does not wait for its time: the device plays the first `depth` commands from their issue, so the queue runs dry `depth` commands after the issue, and the host's later top-ups then arrive about when the previous command ends; each one that arrives late is an underflow (D moves them with the top-ups). The time is lost at every lease length; at 1 s with the 0.3 s lead it only showed no underflow (L shows it at 1 s). A graph made again (R) and a short untimed play with EOB after the STOP (K, K1) each restore the timed start. The re-upload (W) and the time between trials (G) do not matter. A continuous play's STOP ends with an EOB ACK, and its later trials were clean (day 2).
- INFERRED (FPGA source of UHD 4.10, not observed on the device): the lease's STOP ends the stream inside a packet without EOB (its confirmation is an underflow, not an EOB ACK); `radio_tx_core.v` answers an underrun inside a packet by waiting in `ST_POLICY_WAIT` for the end of that packet, so it takes the next play's first packet, the one that carries the time, as the old packet's rest and drops it, and plays the following packets, which carry no time, at once. Graph construction resets the blocks, and an EOB-terminated burst returns the radio to `ST_IDLE` first.
- For 8c D5: a Replay lease must not end with a bare STOP before another timed play on the same radio, or the next play must be preceded by a burst-closing play (K), and the Mock must model the loss if the lease design keeps it. Whether a host-streamed burst that ends without EOB inside a packet leaves the radio the same way is not tested (the same FPGA path, INFERRED).
