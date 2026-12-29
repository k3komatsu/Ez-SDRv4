# The 20 schemas outside the Kernel, reviewed before the freeze: dispositions

2026-12-30. Reports: `vocab-astra.md` (F1–F23), `vocab-neon.md` (N-F1–N-F24). Checks of the repairs: `vocab-check-astra.md` (A1–A9), `vocab-check-neon.md` (N1–N8), `vocab-recheck-neon.md`.

## Repaired

| Finding | What was done |
|---|---|
| F1, N-F20 | `LATE_COMMAND.applied` is the instant given to the start instead of the one asked; absent when none was given; no evidence of samples (RM-11) |
| F2, N-F1 | `TIME_ERROR.late_by_ns` is absent when nothing was measured or computed; no stand-in, no saturation |
| F3 | `TX_UNDERFLOW.outcome`: `ended`, `resumes`, `unknown`; Python says "start it again" only for `ended` |
| F5, N-F19 | `starts_at` on `send_asap`; `resumes_at` only after a drop; `late_at_device` is an attribution, not a proof |
| F10, N-F8 (list) | a list written for an object is refused in `radio.rf_envelope` |
| F11, N-F3 | the open `model` needs a dot, `version` is not `-` |
| F13, N-F4, N-F5, N-F6 (points) | the schemas state the bounds the readers hold |
| F14 | a body on the first `hello` is refused |
| F16, N-F16 | `read.size` is gone; a reply member with no value is left out |
| F17 | Python reads absent and null alike |
| N-F9 | counts are `uint64` in the schema |
| F6, F8, N-F2, F9, F12 (names), F15, F18, F19, F21, F22, F23, N-F15 | descriptions and rules say what the code does; no shape changed |
| A1–A9, N1–N8, and the three minor findings of the re-check | repaired; A1, A2, A6, N1, N2b by the meaning of `applied` rather than by deferring the event |

## Not taken

| Finding | Why |
|---|---|
| F4 | `sim.radios` is provisional by the owner's decision of 2026-12-27 (CH-13, KL-68); OV-12 now names it as the one file outside the freeze |
| N-F11 | typing the envelope in the reply frame would make each new envelope member a new protocol; the description names its schema |
| N-F10 | client and server ship together, so a new protocol is cheap when `connect` needs another key |
| N-F2 (enum), N-F14 | `kind` also names what the Provider was doing when no Action is to be named; an enum would close it |
| F7, N-F24, N-F13, N-F7 (optional members, per-link), N-F21, N-F22, N-F23, N-F8 (antennas per direction) | an optional member or a wider value is additive after the freeze (OV-12b) |
| N-F7 (signs), N-F12 | documents the Provider writes, never read back as input; the bounds add nothing |
| F12 (phase folding) | differs only for angles beyond about 1e15 degrees, in a provisional section |
| N-F6 (keys, negative frequency), N-F17, N-F18 | the reader refuses or the value is harmless; names in a provisional section are described instead |
| F20 | an inherited Kernel description; `partial`, marks and memory captures are stated in HD-13 and RS-30 |
