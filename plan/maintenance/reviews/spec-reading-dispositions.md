# Reading a scheduled capture, and work past the end of a Run: decisions on the reviews

Origin: the second part of the blind prediction (14 programs, 2026-12-29). The owner decided `RunResult.capture(output, index=None)` the same day.

Neon on the first commit (2026-12-29): PASS, five minors.

| # | Finding | Decision |
|---|---|---|
| 1 | README: the 145 ms of an overflow hold at 1 MS/s, and `connect` returns 1 ms after the start | Taken |
| 2 | Examples: a capture past the end raises, it is not merely "not done"; a refused stop of a stream warns | Taken |
| 3 | Examples: `inputs=[ezsdr.waveform(x)]` hides that the burst needs the reference | Taken |
| 4 | EA-16's row of `run` still named `capture(output_id)` | Taken |
| 5 | `index=np.timedelta64(0)` gave a `TypeError`; an artifact that is no capture would count | The first taken. The second not: the only Sink writes captures, and a Sink of another kind decides its own reading |

A second change, which raised for work scheduled at or after the end of its Run by comparing instants in Python, got **FAIL** (six majors) and was **withdrawn**. The end does not say what was done: the loop still runs the round at the end, a simulated Run goes on to its next wakeup, and the radio sends a burst that begins within its in-flight window. The Manifest lists only the clocks that were registered, under the Provider's node names, and it crashed on a component's port clock. Who cancels the work has to tell it; so both radios now refuse a burst that the end of the Run cancels (RM-16, 2026-12-29).
