# 2026-12-08: 8c probe, steps 4 and 6 — kill and cable pull on #1, the UBX moved to #1 slot B, two Replay ports (B1b, B7 two-port-lead, B10 ports 2, B4)

Probe `replay_probe` binary 79aac430 (`work/8c` 9848fe23; [conditions.json](conditions.json)). Rows (made by script from the logs): [results/](results) (`step4.jsonl`: one row per kill or cable trial; `step6.jsonl`: the probe's rows of step 6). Raw logs: [raw.txt](raw.txt). Procedure: [plan/phase8/bench.md](../../plan/phase8/bench.md), "3 日目 12-08", items 2 and 3 (the steps 4 and 6 of the 8c table). Earlier probe sessions: [2026-12-07-8c-probe](../2026-12-07-8c-probe/README.md), [2026-12-07-evening](../2026-12-07-evening/README.md). Transmits: #1 only, 1 GHz, gain 0 dB, amplitude 0.5. The owner's attenuator confirmations were logged at 10:46:07 (step 4) and 11:15:02 (step 6, both slots), each before the first transmit of its step.

## Step 4: kill and cable pull (10:45-10:57)

Wiring: #1 TX/RX -> att (>= 30 dB) -> splitter -> #1 RX2 and #2 UBX RX2; the monitor on #2 (1 MS/s, 10 ms windows) saw the RF. play-forever on #1 at 10 MS/s, tiled length 4096, continuous or lease (1 s, depth 2). Loud = a window above -70 dBFS; the monitor's quiet level before any transmit was a median of -80.18 dBFS (`pre-quiet.mon.log`, 504 windows; its first two windows, -52.90 and -69.09, are the monitor's start), the loud level a median of -63.0 dBFS (max -53.0 to -53.5).

| Trial | Event | RF stop after the event | Then |
|---|---|---|---|
| c1 continuous | SIGKILL of the play-forever container | **15.83 s** (RF stayed on until the reopen-check, which started 15 s after the kill, was opening the board) | reopen-check: moving=0 on both ports; quiet after |
| l1 lease | SIGKILL | **1.68 s** | reopen moving=0 |
| p1 continuous | cable pulled: link down 44.28 s | **62.01 s after the pull = 17.74 s after the re-plug** (on throughout the pull) | reopen moving=0; quiet after |
| p2 lease | cable pulled: link down 50.10 s | **1.47 s after the pull** (during the pull) | reopen moving=0 |

In both cable trials the host's play-forever kept printing `PLAYFOREVER alive … underflow=0` after the link went down (p1: 19 rows to host 97.5 s; p2: 22 rows to host 112.5 s; `underflow` 0 throughout): it did not notice the lost link. UHD reported `x300 fw communication failure` #1–#3 (`fw poke32 - reply timed out`) and the task-loop exit in both logs; in p1 `alive` rows continue after them. In p2 no `LEASE_CMD` row follows the link-down (the last, idx 49, at host 50.67 s; the link went down at about host 51.2 s by the epoch clocks): the lease feeder stopped topping up, and RF stopped 1.47 s after the pull, which fits the 1 s command length with depth 2.

## Step 6: the UBX in #1 slot B (11:15-12:01)

| Item | Result |
|---|---|
| B1b `info` (also `B1b-pre.log` at 11:15:05, identical rows, not in step06.out) | PASS: Replay#0, 2 ports, 1 GiB, 8 B word, no FFT; 2 radios, 2 DDC, 2 DUC |
| B7 two-port-lead, leads 50, 20, 10, 5, 2, 1 ms × 3 | 18/18 trials: both ports' EOB ACKs received (`eob_ack=2`), 0 underflow, 0 late, 0 sequence error, stops confirmed. `VERDICT B7 INFO least lead (ms) with no late event in all trials: 1.0` (the smallest lead tried) |
| B10 `--via replay --ports 2 --marker`, 200 MS/s × 3 | PASS (4 194 304 samples per port, no record error, the marker found on both ports). `marker_onset_index` 200 342 on port 0 and 200 306 on port 1, the same in all three trials (marker delay 200 000) |
| B4 short sweep, 2 ports, lengths 2, 64, 510, 4096, full (tiled to 4096 words), 200 MS/s, 30 s × 3, continuous | **PASS** 15/15: no underflow, late, sequence or queue-full event, stops confirmed; STOP → EOB ACK 84 987–144 734 ticks |
| the same, lease (1 s, depth 2) | **PASS** 15/15; no starvation; top-up interval at most 1 305 ms; slack at least 994 ms except length `full`, whose commands are 0.671 s long (slack 666 ms) |
| B4 long, length 2 (tiled), 2 ports, 300 s × 3, continuous | **PASS** 3/3, same clean counts, STOP → ACK 89 612–116 998 ticks |
| the same, lease | **PASS** 3/3; no starvation; max interval 1 303 ms, min slack 994.5 ms |

## Reading

- VERIFIED (X300 #1, UHD 4.10, probe 79aac430, 10 MS/s TX, 30 dB loopback, one trial per cell): **a killed or cut-off host does not stop a continuous Replay play**. After a SIGKILL of the process, RF went on until a later process opened the board (15.8 s here, when the reopen-check began its open: that this open stopped it is INFERRED from the timing); after a cable pull it went on for the whole pull (44.3 s) and 17.7 s beyond, until the same open, and nothing on the host noticed (`alive … underflow=0` kept printing). A lease limits it to about the outstanding commands: 1.68 s after the kill, 1.47 s after the pull, both for a 1 s lease of depth 2.
- VERIFIED: after each trial the reopen-check finds no Replay port moving (`moving=0`), and the monitor on #2 sees the RF stop.
- VERIFIED (X300 #1 with UBX-160 v2 in slot B): both Replay ports play a 200 MS/s waveform without an underflow, in continuous and 1 s lease mode, for 30 s (all five lengths) and for 300 s (length 2, tiled); 2026-12-07-evening had one port (length 2, 300 s, continuous) clean, and two ports now agree. The `full` length's lease slack (666 ms) is shorter only because its command is 0.671 s long, not a starvation.
- VERIFIED: a two-port start with a lead down to 1 ms raised no late event on #1; the lead was not tried below 1 ms, and only the events were read (no RF observation in step 6).
- INFERRED: RF on slot B transmitted and was received: B10's marker passed through both ports' loopbacks (index 200 306, 200 342); the marker onset differs from 2026-12-07's slot-A-only value (200 331–200 332) by +10 and −26 samples, unexplained and not examined.
- Not established: whether RF continued with the 10 GbE link down for any other reason than the Replay playing (the monitor shows power, not the waveform); the kill trial's RF stop time depends on when the later process opens the board (c1: 15 s sleep), so it is not a property of the Replay alone; p1's stop 17.7 s after the re-plug came from the finish script (`docker kill` of the stranded play-forever, then wait for the link, then reopen-check) — the logs do not time those separately.
- Host load was not logged in these files.

## Decisions it feeds

- 8c D5 / the lease: a lease bounds the RF left running after a host loss to roughly lease length × depth, a continuous play does not bound it; that is what a Module's watchdog or lease default has to rely on. The choice is the owner's (user-visible).
- The lease depth 2 at 1 s needed no change on two ports; nothing here reopens it.
- The host's play-forever not noticing the link loss (alive, `underflow=0`) is a fact the Module's host-loss handling cannot take from the probe's counters.
