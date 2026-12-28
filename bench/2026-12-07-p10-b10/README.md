# 2026-12-07: P10-B10 — Phase 10 stage B's responder answers a PING on the #1 loopback (first hardware run)

Code `1915b8b9` (`work/p10`, stage B's end, before its landing). Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/b10.jsonl](results/b10.jsonl). Raw logs: [raw.txt](raw.txt) (in the day's archive, `p10b10.36.*.log`). Transmits: #1 OBX, 1 GHz, gain 0 dB, PING amplitude 0.7 (1 000 samples), PONG 0.1 (500 samples), 1 MS/s, 30 dB loopback.

| Turnaround | Result |
|---|---|
| 20 ms (clean, asserted) | **FAIL** at trial 1: `the PONG's energy began -19040 samples from its target plus the loopback delay (tolerance 4)`; booking `on_time`, the booked instant passed `assert_pong_asked_at_the_expected_instant` |
| 10 ms ×10 | Run completed, readable; every trial onset 11 048, target 20 044, error −9 040, `on_time` |
| 14 ms ×10 | the same; target 24 044, error −13 040 |
| 50 ms ×10 | the same; target 60 044, error −49 040 |

In every trial the loopback delay is 44 samples, the noise about 6.7e-9, the PING about 1.79e-4 and the "PONG" power 14.8–15.2 dB under the PING (the amplitudes predict 16.9 dB). The detected onset, 11 048, is the first index `analyse` searches (the PING's onset 10 044 + 1 000 + the moving-mean window, less half of it): the power right after the PING is already over the threshold and stays there, whatever the turnaround.

Open at the time (settled by the rerun below; not settled by these logs: the captures were in temporary directories and are gone): whether the PONG was transmitted at once, ignoring its booked time, or the energy after the PING is something else that the threshold catches (the transmit front end's leakage after a burst, say) with the PONG later at its target. A rerun that keeps the capture decides it. `REACTION_BOUND_NS` and `PONG_TOLERANCE_SAMPLES` are not reviewed on this run.

## Diagnostic rerun the same day (13:09–13:10, captures kept)

The same test at 50 ms ×3 and 20 ms ×1, with an uncommitted four-line dump of the capture added to `hardware_responder.rs` (removed afterwards; logs `p10b10-dump.*.log` and the captures `b10dump/*.cf32` in the raw archive `2026-12-07-day2`, [raw.txt](../2026-12-07-8c-probe/raw.txt)). Read with numpy (complex means and powers against the PING's mean over [onset+50, onset+950], onset 10 044):

| | all four captures |
|---|---|
| mean over [onset+1010, onset+1500] against the PING's | 0.178–0.179 at 178–180° (opposite to the PING) |
| power after the PING, 500-sample windows at +1000, +2000, +4000, +6000, +9000 | −15.0, −16.5, −19.9, −23.2, −28.2 dB (decays, time constant about 5 ms) |
| power over [target+5, target+495] | −16.9 to −17.0 dB, phase +87 to +89° against the PING (the PONG is (0, 0.1), the PING (0.7, 0)) |
| PONG edge (Q, half amplitude) | exactly target + 44, the loopback delay: timing error 0 |

So the PONG goes out at its booked time. The energy right after the PING is the receive front end's automatic DC-offset correction unlearning the PING, a constant (DC) waveform: UHD enables the X300's correction by default (`rx_frontend_core_3000.cpp` `DEFAULT_DC_OFFSET_ENABLE = true`, the FPGA's `rx_dcoffset.v`; the Module does not touch it). `analyse` takes the first window over its threshold after the PING, so it reports that tail. The FAIL is the test's (DC waveforms and a search that starts at the PING's end), not the responder's; the FakeDevice has no DC correction, which is why the default suite passed.

## Rerun with tones (evening)

The test with PING and PONG as tones at +fs/8 (`e9f0a45e`) passed 40/40 at 20 ms (asserted), 10, 14 and 50 ms, timing error 0 in every trial: [2026-12-07-evening](../2026-12-07-evening/README.md).
