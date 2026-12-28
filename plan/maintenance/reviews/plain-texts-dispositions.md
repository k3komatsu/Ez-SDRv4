# Plain texts: review dispositions

Review: Neon, verdict FAIL, 2026-12-28. Principle of the fixes: no guess of a stream's state; a sentence that is true in every state.

| Finding | Disposition |
|---|---|
| M1 `_explain_value` sends `status`, can raise `KeyError`, falls back to stream 0 | Fixed: the stream is read from what `connected` returned; unknown, no stream is named; no request |
| M2 `_not_receiving` claims a receiving stream is not receiving | Fixed: removed with its `status` request; `CaptureTimeout` ends with a condition and what to do (EA-17f) |
| M3 `sdr.rx` named with two radios | Fixed: `sdr` only when the Session has one radio |
| M4 transmit text advises `stop()` on a finite burst and a duration | Fixed: nothing playing or booked; `stop()` ends a repeat, a finite burst ends by itself; no duration in any text. The README's sweep keeps its sleeps for now |
| M5 `switch` named where it is refused | Fixed: left out on a transmit Replay radio; elsewhere "replaces a playing repeat" |
| M6 exception table omits `ServerError` and Python's own exceptions | Fixed |
| M7 the running-stream guard is untested; PT-3's name | Fixed: the guard is gone; PT-3 is the sentence's row |
| m1 `_closed` hides the Ctrl-C text; unset when the close raises | Fixed (PT-8); rows C89-3-08 and C89-3-09 re-anchored |
| m2 README omits `sink.` and `sim.*` on a real radio | Fixed; the real-radio half is from UR-12's code, not run |
| m3 45 samples is not rate-dependent | Fixed (run at 1 and 5 MS/s) |
| m4 `CaptureGap` for a late start, recorder `Rejected`, default gain | Fixed; 1 GHz and the 24-sample head are not added (not on the fix list: the README is kept short) |
| m5 `Rx` docstring against `start` and `connect` | Fixed |
| m6 README test silences every warning, leaves the seconds unchecked | Fixed |
| m7 the user's stream name is not used | Fixed |
| P25 (not in the review) `start()` on a streaming stream | Fixed: names `stop()`, then `start(...)` (PT-5) |

Neon re-check (2026-12-28): FAIL, 1 major, 3 minor, all taken as its smallest repairs: both receive texts also name a booked start and say to stop once it runs; receive Replay in the README; `switch` and Replay in `Tx`; the two guards of the timeout advice are tested.
