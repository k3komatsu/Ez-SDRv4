# 2026-12-07: 8c probe, steps 0–3 — the Replay block on X300 #1 and #2 (B1, B2, B3, B5–B10)

Probe `replay_probe` (`work/8c`, `plan/phase8c/tools/replay_probe/`; the binaries and what each ran in [conditions.json](conditions.json)). Rows (made by script from the logs): [results/](results). Raw logs: [raw.txt](raw.txt). Procedure: [plan/phase8/bench.md](../../plan/phase8/bench.md), "2 日目 12-08" — run the same day as day 1, 13:07–14:24. Steps 4–6 (kill and cable pull, B3 long runs, the board move) are left for the next bench day. Transmits: #1 OBX only, 1 GHz, gain 0 dB, amplitude 0.5, 30 dB loopback.

## Results

| Step | Item | Result |
|---|---|---|
| 0 | B1 `info`, #1 and #2 | PASS on both: Replay#0, 2 ports, 1 GiB, 8 B word, no FFT |
| 1 | B9 connect only, 4 orders × one- and two-device strings | 8/8 PASS |
| 1 | B10 `--via replay`, 1 and 2 ports | PASS (4 194 304 samples at 200 MS/s, no record error) |
| 1 | B10 `--via host`, B8 baseline | first **FAIL**, 0 samples: the probe never made Radio → DDC an active edge (`Cannot forward action stream_cmd … no neighbour found`). Fixed (`976c3c94`): B10 host receives; B8 baseline PASS, 6 × 10⁹ samples at 200 MS/s in 30 s, 0 overflow, 0 gap |
| 1 | B2 upload, #1 | 1 port: 16.0, 161.8, 343.5, 373.4 MB/s median at 4 MiB, 64 MiB, 512 MiB, 1 GiB. 2 ports in turn: the same per port. 2 ports concurrent: 31.9, about 310, about 645 MB/s aggregate at 4, 64, 512 MiB |
| 1 | B2 upload, #2 | 1 port: 16.0, 161.9, 342.9, 373.1 MB/s median |
| 2 | B9 with play, 4 orders | 4/4 PASS |
| 2 | B5 `--tx replay`, 10 MS/s ×10 | onset − requested tick 720 ticks (3.6 µs) in every trial |
| 2 | B5 `--tx host` | first **NOFREE** (exit 4, #1 power-cycled): the probe never made DUC → Radio an active edge, so the burst never reached the radio and its EOB ACK never came. Fixed (`79aac430`): 10 trials, 720 ticks in every trial, every burst's EOB ACK received — the same delay as the Replay |
| 2 | B7 `late` (play 50 ms in the past) ×3 | 20 `TIME_ERROR` events each; **RF appears 0.39–0.49 ms after the play issue** and plays until the STOP |
| 2 | B7 `stop-before-at` (STOP 200 ms before `at`) ×3 | STOP issued without error; **RF appears at `at`** (the 20 ms window around `at` at −24.5 dBFS, noise −72.4) and stops about 6.5 ms later; the EOB ACK comes 1 310 721–1 392 641 ticks (6.6–7.0 ms) after `at` |
| 2 | B7 `policy` (BURST written to 0x1204, then `stop-before-at`) ×3 | register read 1 before, 2 after, restored to 1 at exit; the result is the same as under PACKET |
| 2 | B10 with marker, replay and host, 200 MS/s ×3 | marker onset index 200 331–200 332 by both paths (marker delay 200 000); host capture's first sample at the requested tick exactly |
| 2 | B6 STOP → EOB ACK, continuous ×10 per rate | median 66.0, 13.8, 7.0, 1.52, 0.58 ms at 1, 5, 10, 50, 200 MS/s |
| 2 | B6, lease ×10 per rate | median 66.4, 13.7, 7.0, 1.45, 0.45 ms (confirmation by the lease's UNDERFLOW) |
| 2 | B8 at 200 MS/s, 30 s, beside play / upload (64 MiB) / both | 3/3 PASS: 0 overflow, 0 gap, 72–73 uploads completed beside the receive |
| 2 | B2 port 1 upload while port 0 plays at 200 MS/s, continuous and lease | PASS, 64 MiB at 160.9 / 160.4 MB/s median, no TX event on port 0 |
| 3 | B3 untiled length 2, 200 MS/s | **NOFREE** (expected to fail, M2): 365 409 underflows in 30 s, 2 827 polls found the 128-event queue full, the STOP's EOB ACK was lost; #1 power-cycled. Untiled 64 and 510 were then dropped |
| 3 | B3 tiled (4096 words), lengths 2, 64, 510, 4096, full, continuous ×3 | 15/15 PASS: no underflow, late, sequence or queue-full event, every STOP confirmed |
| 3 | the same, lease (depth 2, 1 s) ×3 | 15/15 PASS |
| 3 | lease depth 2–5 at `--lease-s 1`, length 4096 ×3 | 12/12 PASS; slack about 1.0, 2.0, 3.0, 4.0 s, top-up interval at most 1.305 s |
| 3 | lease depth 2–4 at `--lease-s 0.1` | **FAIL** each (verdict: underflow): trial 1 of 3 clean every time; trials 2 and 3 had 4–9 underflows. No starvation (slack at least 94, 194, 294 ms) |
| 3 | lease depth 5 at `--lease-s 0.1` | PASS, 3/3 |

## What it settles and what it opens

- VERIFIED (X300 #1, UHD 4.10, FPGA 39.3): the Replay plays from DRAM at 200 MS/s with no underflow over 30 s once a short waveform is tiled to 4096 words (M2), continuous and in 1 s leases; a host receive at 200 MS/s stays clean beside play and upload; uploading to one port does not disturb playback on the other; a timed play starts with the same delay as a timed host burst (720 ticks at 10 MS/s); STOP → confirmation takes about 65 000–75 000 samples' time at 1–50 MS/s.
- VERIFIED, for 8c's design (M4): **a play requested for a past time is not refused — it radiates at once**; **a STOP issued before a timed play's start does not cancel it — it radiates from `at` for about 6.5 ms (10 MS/s) before the STOP takes effect**; the radio's BURST error policy does not change either. Whatever the Module promises about a late or cancelled Replay start must hold without relying on the device to suppress it.
- VERIFIED: an untiled two-sample buffer at 200 MS/s floods the 128-event queue and loses the STOP's confirmation (M2/M3): the Module must tile (or refuse) short waveforms and must not rely on one queued event.
- Settled the same night ([2026-12-07-evening](../2026-12-07-evening/README.md), 5c and 5d: a lease's STOP makes the next timed play in the same graph start at once). Open at the time: at `--lease-s 0.1` and depth 2–4 the underflows appear only in a process's second and third trials: the first within the trial's first three commands (0.2–4 ms after a nominal command boundary), the rest 4–5.6 ms after one, the offset growing slowly over the trial (about 5.1 ms at command 55, 5.6 ms at 197); none at a boundary. Something a previous trial's STOP leaves behind is INFERRED; to be read in the logs (`LEASE_EV`, `EV`) and the FPGA's `axis_replay.v` before the lease depth (8c D5) is decided.
- The probe defect (two graph edges, found here) is fixed on `work/8c` (`9848fe23`); its B10 host and B8 results above are from the fixed binary only.
