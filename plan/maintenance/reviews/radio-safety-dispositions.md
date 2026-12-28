# A real radio transmits only where its owner allowed, and only on a locked LO (B3, D9, D10): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (1 major, 9 minor), Neon FAIL (4 major, 6 minor). Neither found a path that transmits outside the bands or without a section.

| Finding | Disposition |
|---|---|
| Opus 1 (major), Neon M1: the lock wait is in no declared lead, channel after channel, and a host-fed transmit configures only inside the in-flight window | taken: every channel is applied first and all are waited for under one bound; the owner configures as soon as UR-26 allows; UR-42, RM-14, RM-40 and KL-73 (first numbered KL-72) say the lead has to hold the lock time. The declared leads are unchanged (the time is not measured) |
| Neon M1: a gain or antenna change applies the frequency again and waits for the lock | not taken: the Module applies a channel's whole settings and does not tell them apart; a locked LO answers at the first read |
| Opus 2: a Replay stream that never locks holds the upload queue | taken as a sentence in UR-42; no code |
| Opus 3, Neon M3: the offered centre can be refused | taken: a whole hertz, rounded into the band |
| Opus 4, Neon M3: "or a lower rate" where no rate helps | taken: only for a carrier strictly inside a band |
| Opus 5: a BasicTX or LFTX near 0 Hz needs a negative band edge | taken: a range that crosses 0 Hz is folded (RM-19) |
| Opus 6, Neon m5: UR-41 and other texts name the wrong default frequency, the old carrier rule or leave the section out | taken |
| Neon M2: a negative rate admits an out-of-band carrier; `clamp` panics on an empty interval | taken: a rate that is no rate is a violation of its own key; empty intervals are dropped |
| Neon m1: a rate of another kind reports the wrong key | taken |
| Neon m2: bands merge within SB-6a's tolerance at `validate` | taken: compared exactly |
| Neon m3: the sensor list is read at every poll | taken: once per direction and channel (no test: only `UhdDevice` has it) |
| Neon M4, Opus 7: the poll ignores a Stop and the Run's end, the superseded burst is refused aloud, and the Stop test cannot fail | taken: the wait ends, the booking is left to the halt, no `COMMAND_REJECTED`; the test locks after the Stop |
| Neon m4: the server opens a device for a child Run, a section that does not parse, or a request `coerce` strips | taken: `check_rf_envelope` parses the section and looks at refused requests; `run_child` calls it |
| Opus 8: bench texts and `bench_8c3.py` assume the carrier rule | taken; the tool's stale selector key `replay` is `tx_replay` |
| Opus 9, Neon m6: refusals without a test or a row | taken: rows RS10-RS33 and their tests |
| Opus 10: the first read after a tune may show the old lock | taken as an INFERRED sentence in UR-42, for the bench |

The configure turn now comes before the in-flight window (UR-26). The `applied`, `rejected` and `timing` instants of five `tx::tests::e2b` snapshots move earlier with it, and
`ur_21_a_configure_refused_after_a_loss_leaves_the_record_as_the_loss_made_it` starts its turns at 11 ms so that N55B-90 still kills. The 300 mutation rows on `provider/tx.rs` and its tests were run again: all killed.

## Re-check of the fixes

Neon, 2026-12-28: FAIL (2 major, 4 minor).

| Finding | Disposition |
|---|---|
| M1 (major): a receive Replay owner refuses an abandoned wait aloud | taken: it refuses through `device_failed`; callers ask `DeviceError::abandoned` |
| M2 (major): a transmit Replay owner drops an abandoned booking, so no record says it was cancelled | taken: the booking goes back to the list, as for a loss |
| m1: `run_child` opens a radio before it refuses a Spec that does not parse | taken |
| m2: a range that touches or lies below 0 Hz is not folded; 0 Hz is not inside a band from 0 | taken (RM-19) |
| m3: the Run's-end test does not show a poll; `asked` is untested and counts `-1` | taken. `Streams::ended` still has no row of its own: a transmit stream's end queues a halt too |
| m4: EA-14a omits UR-41 | taken |

Neon's last check: PASS; its one minor (the advice reads the sign of the carrier) taken. Rows RS34-RS42 are new.
