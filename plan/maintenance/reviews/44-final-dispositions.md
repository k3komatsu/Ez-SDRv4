# Dispositions: the independent review of the whole step (Astra, 2026-12-29, on `cc2d8897`)

FAIL: 5 majors, 4 minors. Each was checked against the code before it was decided.

| # | Finding | Decision |
|---|---|---|
| 1 | Major: a receive segment whose cut has passed ends only on a `Timeout`; while the device keeps returning unusable results (`BadPacket`) it never ends, its successor never begins and its start is never answered | Accepted. The quiet end is judged after every result without a usable sample, with the same allowance for late samples. The fault is older than the step, but a call now waits on it |
| 2 | Major: a Replay play whose control response failed (UHD's `op_failed` that is no full queue) is told as `not_started`, and its port is not settled, although the command may be queued | Accepted: transmit safety. A play that reached the device and returned an error counts as possibly taken: the port is stopped and settled, the start answered `uncertain`. Only an answer (a full queue) and an error before the call reached the device prove that nothing was taken |
| 3 | Major: the warning on a refused start that was only booked says "It did not take effect; ask again", also when samples may have gone out | Accepted. The warning of a refused start gives the reason and claims nothing more; an `uncertain` answer nobody waited for has a warning of its own, with what the waiting call says |
| 4 | Major (inferred): a Replay issue edge reads "a port of this radio is unusable" before it claims its booking, so a failure published in between does not refuse it | Not done. The order "this stream issued, then the other port failed" is a legal one, microseconds earlier, and has the same result: R5 refuses bookings and does not end streams already playing. The stream that issues uses its own healthy port, and the user is told of the failed one |
| 5 | Major (inferred): a Replay owner whose own time reads fail for ever, while the control thread's succeed, never answers | Not done. Both make the same call on the same device (`Bundle::time_now_of`), so one side cannot fail for ever alone: a dead link ends the device after 1 s (UR-29), and after a passing failure the owner's next turn goes on |
| 6 | Minor: two more places free a waveform under the streams' lock (a switch that replaces a paused repeat; switches cancelled with their repeat) | Accepted, as decided for the first (3a) |
| 7 | Minor: a receipt lists every booked start to see whether its own was only received | Accepted: `AskedStarts::end_received` |
| 8 | Minor: the instant returned by `now`, `sleep` and `wait_until` is the client's own record, so changing it changes what counts as passed | Accepted: the client keeps a copy |
| 9 | Minor: README, docstrings and EA-16b promise silence after `stop` and "nothing was sent" on `Rejected` without the exceptions | Accepted: the exceptions stand beside the promise (KL-58, an uncertain start), and EA-16b says which failures set the values back |

## The fixes and the rehearsal of the gate

- Row 1: the receive Replay owner and the simulator cannot hang the same way (host-clock deadlines; no device results). A block no newer than one already seen is no sign that more samples come.
- Row 2: `DeviceError::reached` is now also right for a play refused by the wrapper's own checks. The argument checks inside the native call cannot be told apart and count as possibly queued. How a real device answers a STOP after a failed play is not measured; without an answer the port is unusable at its deadline.
- Rows 4 and 5 stay as decided.
- The rehearsal of the gate (`cc2d8897`) passed but for five mutation rows. E2A2B-09 and Q10D-19 no longer compiled. MT3-14, N48S1-14 and phase7/R07 survived because the step had moved the code or the path their tests reached; none showed a fault: the first mutates `abandon_for` now, the test of the second also refuses a false `TX_UNDERFLOW`, the third names a test that reaches the line.

## The re-check of these fixes (Neon, 2026-12-29, on `b4a9118d`): FAIL, two majors, both taken

| # | Finding | Decision |
|---|---|---|
| 10 | Major: `_event_warnings` reused the name `starts` for a text, so an answer in doubt or a refused command after a late start in one reply raised `AttributeError` or `TypeError` | Accepted: renamed; a test with both events in one reply |
| 11 | Major: a play that failed after it reached the device was recorded as returned at its call, so an UNDERFLOW of the command before it could confirm a STOP that had not taken effect | Accepted: its return is unknown (`i64::MAX`), as after a failed time read. A test whose call stalls over the dry edge: the port ended at the old UNDERFLOW before |

Neon's re-check of rows 10 and 11 (`f0a52496`): PASS, one minor, taken (the test also asks that the port's end was observed).
