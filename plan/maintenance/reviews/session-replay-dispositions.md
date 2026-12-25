# RS-20 and RS-4 before the freeze — dispositions

Owner, 2026-12-25: RS-20's promise stays and becomes the obligation of whoever builds a replay, outside the Kernel; the two checks only tests called go, with `RunError`'s `ReplayDivergence` and `StructuralMutationForbidden`.

## The recommendation, checked by Astra and Neon

| Point | Disposition |
|---|---|
| Both: the direction is right, but the log does not say which waveform an Action carried | a log entry's `waveform` (its own owner decision, [dispositions](log-waveform-dispositions.md)) |
| Astra: a replay also needs the waveforms' bytes and a child's documents | stated in RS-20 |
| Neon: also delete `RunNotRunning` and `IllegalTransition`, which no public call returns | no: the Kernel itself constructs them; an unreachable public variant costs nothing after the freeze |
| Neon: make `RunError` `#[non_exhaustive]`; Astra: keep it exhaustive | kept exhaustive: neither removed variant has a future use in the Kernel |

## Code review (Neon)

| Finding | Severity | Disposition |
|---|---|---|
| `rs_48_action_set_is_closed_and_schematised` lists the Actions by hand, so it does not show that no structural one exists | major (a Test line) | RS-4 names `ov_22_schema_freeze`, which pins both sets |
