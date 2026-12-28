# The radio tells a late receive start (RM-25): dispositions

Review of the code, 2026-12-28: Neon FAIL (3 major, 4 minor).
The same step holds two fixes of the pre-freeze review (D15): a capture request the Run ends before is answered (HD-13), and every run of samples in which a channel is invalid is annotated (HD-15).

| Finding | Disposition |
|---|---|
| M1: an untimed `start_rx` takes effect at the Kernel's `now + lead`, so `rx.start(); rx.stop()` leaves the stream running | taken: both Providers hand `command_instant` no instant for an untimed start (RM-25, cited from MR-29 and UR-25) |
| M2: MockRadio tells a segment that a device loss at its origin leaves unbegun | taken: the telling is skipped; the order of one tick's work is unchanged |
| M3: uhd-rx drops the telling while its extrapolated clock reads before the origin | taken: samples from the origin on, or a missed start that ends the segment, say it has begun |
| m4: a stalled Replay record settles untold; an Abort just after the origin races | taken: told before it settles; the race is stated in UR-25, no code |
| m5: RM-10 and RM-25 wording | taken |
| m6: MockRadio keeps an unlinked stream's booking; no test of the pruning | taken: kept only for a linked stream; `retained().asked` |
| m7: untested branches, and LS08 does not reach its branch | taken: LS14–LS23; LS08 points at a unit test that reaches it |

Re-check of the fixes, 2026-12-28: Neon FAIL (1 major, 2 minor); the seven above are repaired.

| Finding | Disposition |
|---|---|
| M1: the order of SigMF annotations is no longer tested (mutant D26 lives) | taken: the test's channels swapped |
| m2: `sigmf_meta` adds the length of a hand-built map's segment unchecked | taken: refused as HD-15; LQ03 |
| m3: a capture that raised `RunEnded` is told again at `close` | taken |
