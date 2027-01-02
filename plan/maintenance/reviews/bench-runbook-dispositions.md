# The bench runbook (46): review findings and what was done (2027-01-02)

Astra (medium) and Neon read the first version (`6c6cf3a8`) with the same prompt; both FAIL. Nothing had run on hardware.

| Finding | By | Disposition |
|---|---|---|
| An exported `EZSDR_TX2_ATTENUATOR_CONFIRMED` or `EZSDR_D9_CHANNEL` from before makes a receive-only step transmit, or send on slot B | Astra | Taken: the set-up block unsets every `EZSDR_*`; the receive-only call says `=0`; `tx` refuses without the day's mark of the wiring |
| `hw_ur17_receive_call_duration` sets both slots' transmit LOs in its clean-up, yet stood before the owner's check | Neon | Taken: moved after it. The other receive-only tests were read for the same: none touches the transmit side |
| `hw_b8_raw_in_flight_window` sends magnitude 0.566, over the bench's 0.5 | Astra | Taken: it sends `transmit_samples`, which asserts the bound |
| `hw_8c_rx_replay_module` needs two channels; the mixed boards of #1 give one | both | Taken: the selector, per call |
| `LOLOCK` does not say which frequency was slowest | both | Taken: `slowest_hz` |
| Stop conditions of `phase8/bench.md` missing, one blanket retry | both | Taken: `judge` writes `STOP` and nothing runs until the power cycle |
| A skipped transmit cell, a failed example or `hw` before `nicbytes` reads as a pass | both | Taken: `thr` asks for each cell's PASS line; the examples run through `py`; a `grep` for `bench_8c3.py` |
| Ctrl-C does not reach the test (PID 1) | Neon | Taken: `--init`, tried with a sleeping container |
| No confirmation of the PN before `hw_c7_starved`; the migration example not pasteable; 300 trials of row 13; log names; load record; D2's meaning; 1 GbE probe and MTU | both | Taken |
| A whitelist of variables for the container | Astra | Not taken: the whitelist is what hid the new variables; they are unset at the start instead |
| Filter the LO frequencies by the board's range | Astra | Not taken: UHD clips without an error (`phase8/bench.md`) and the test leaves out what was not reached |

Neon's re-check of the rewritten page: PASS, five minor findings, all taken (`thr` in the set-up block and behind `ready`; a probe log per call; the `bench_8c3.py` patterns; `DEVICE_LOST` asserted in `rehearse_overflow`, since the test never printed it; shell details).
