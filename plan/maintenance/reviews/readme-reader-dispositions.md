# A new reader of the README (2026-12-29): decisions

A Sonnet agent that had never seen the tool read the README, wrote 12 programs with a prediction each, and ran them on the simulated radio. Its report's numbers are kept.

| Finding | Decision |
|---|---|
| A1: received samples beyond full scale are clipped and nothing says so while the Session runs (only `rx_clipped` in the Manifest) | `capture`, `result` and `pieces` warn (owner, 2026-12-29; EA-16h) |
| A2, B4: a capture that holds a receive start begins with up to 24 zeros | told in the README (KL-47) |
| A3, B2: the default cable turns the phase, and each restart changes it | told in the README (KL-32) |
| A4: an overflow with no capture outstanding is not warned of | kept: no sample asked for is missing |
| A5, B6: the simulator takes `at=sdr.now`, a USRP does not | told in the README |
| A6, B5: a piece's `start` and `sdr.now` are on different clocks | told in the README; a conversion can be added later |
| B1, B7, B8, B9: noise and a profile, a kept file, rate and frequency, a Spec | told in the README; its programs run in `test_the_readme_s_programs_run` |
| C1, C4: `at=1.0`, an empty waveform | the error says what to do |
| C2: `capture(0)` names the wire's key | kept: a refused count is clear enough |
| C3: `no such channel c7` does not list the channels | kept |
| D: words the README does not explain | profile, recorder and Spec are introduced; the rest kept |

Before this, in the same step: a `switch` with nothing playing, and a transmit with no channel, say what to do.

## Review of the change (Neon, 2026-12-29: FAIL, 3 majors, 2 minors)

All taken: `at` is checked on a Replay radio's and a component's request, in `wait_until` and in `set` too; what a channel did not receive validly is not judged; tests of each rail code, the `cf32` view, a Run's result and several pieces; the texts on `.samples`; where `keep=True` writes with a profile taken from an earlier Session. `wait_until(None)` still gets the server's words. Re-check: PASS; its one minor (`pieces` of a `cf32` capture had no test) is taken.
