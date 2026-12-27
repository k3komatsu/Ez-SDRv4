# What Python tells (note 42, landing 2): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (2 major, 8 minor), Neon FAIL (6 major, 6 minor).

| Finding | Disposition |
|---|---|
| Opus M1, Neon 1 (major): a queued warning kept the artifact and span of the call that queued it, so a later capture was lost | taken: both are put on by the call that gives the warning |
| Opus M2 (major): a timed `rx.start` that began late was told nowhere | taken: warned once by the next waiting call, from the SampleClock records, unless a late capture told it; a due, unlisted start costs one `status`. A second radio's own clock root is not judged (KL-72) |
| Opus m7, Neon 2: the instants of `run()` counted from `running` | taken: from `armed`; EA-16f says the Kernel rounds up to a sample instant |
| Neon 3: one `status` per instant on an unlisted clock | taken: at most one a telling |
| Opus m1, Neon 4: clipping judged \|x\| > 1 and copied the waveform | taken: RM-13's own rule, and no copy in range. NaN and infinity never reach it: a waveform that is not finite is refused (EA-16) |
| Neon 5: two contradictions in design 16 | taken |
| Opus m2: the user's own `sink.cancel` was told | taken |
| Opus m3, Neon 12: the refusal row's words and its test payload | taken: the words follow the event kind |
| Opus m4: a refused set-back was marked as told | taken |
| Opus m5: `LINK_BACKPRESSURE` | taken in part: silent for a receive stream a recorder is fed from and no component reads; else warned |
| Opus m6: a component's Action refused because the Run was ending | taken: silent |
| Opus m8, Neon 6: tests that could not fail; `run()`'s server with artifacts untested | taken, with rows TL41 to TL63 |
| Neon 7 to 11: server left on an interrupt; `TIME_ERROR` causes merged; the bound read from a mutable profile; a `None` action; the span computed for nothing | taken |
| Neon 12: `end_unfit` names `starved` also for a pause a late packet began | not taken: the booking does not keep the pause's cause |

## Fix round 2 (re-check: Neon FAIL, 3 major, 3 minor)

| Finding | Disposition |
|---|---|
| 1, 2, 4 (major, major, minor): the late-start warning paired starts with segments by guess, and asked `status` on every call | removed, not repaired (supersedes Opus M2): the radio plans the segments and is to tell a late receive start in a later step (KL-72) |
| 3 (major): `_capture_fed` saw no feed of a Spec Run, and silenced a full link another Sink also read | the silence is removed: the client may name no Module (EA-18), and only a `block` link raises the event, chosen to be told at once (owner 2026-12-27); a capture's gap may be told by both |
| 5 (minor): a sample too large for cf32 became infinity; numpy warned in `_clipping` | taken: refused after the cast; the multiply is quiet |
| 6 (minor): EA-16f said `run` and `close` approximate the start | taken: `run` only |
