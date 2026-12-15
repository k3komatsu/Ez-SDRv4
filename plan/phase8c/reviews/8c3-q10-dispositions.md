# 8c-3 Q10 — the stop writes a detached owner's closing rows — dispositions (orchestrator, 2026-12-15)

Risky step (lifecycle: a detached transmit owner and `Provider::stop`). Bench finding (2026-12-15, [bench record](../../../bench/2026-12-15-8c3/README.md)): in 14 of 15 cuts during a repeat the Manifest had no Replay `end` rows and no burst record, because the owner was inside a UHD call on the dead link when UR-16's join gave up. Owner kept Q10 and asked for a code fix ([decisions](../01-replay-decisions.md), 2026-12-15). Brief, test plan and step-3 reviews: [8c3-q10-brief.md](8c3-q10-brief.md), `q10-plan-astra.md`, `q10-plan-neon.md`, `q10-recheck-opus.md`, `q10-recheck-neon.md` (this directory). Raw sub-step and step-end reviews: `~/.cache/ezsdr-fixes/8c3/`.

Design (brief rev 3): a per-stream `Closing` slot in the device's Replay block; a claim (`By::Unissued`/`Owner`/`Stop`) leaves a tombstone, so the closing rows are written exactly once under the block's lock; the admitted play is marked in flight in the leaf closure; `begin()` checks the tombstone or the block's `swept` flag first; `Provider::stop` sweeps after the receive join and before the segments.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| 3a | Neon | M1 the tombstone check in `begin()` ran too late (post-claim configure, refusals, a re-take loop) | Adopted: check at the top of `begin()`; Q10D-18 |
| 3a | Neon | M2 row Q10D-18 missing | Adopted |
| 3a | Opus | PASS, minors 1–4 (clippy, end_tick tolerance, `order == None`, skip predicate) | Adopted |
| 3b | Opus | m1 the "after the receive stage" order not pinned; m2 `04b` points; m3 `07b` on device 1 | Adopted: dummy rx thread + rx `Begun` hook, Q10D-24; points added; device 1 |
| 3b | Neon | post-sweep slot creation from `apply_values` | Adopted: block `swept` flag, `q10d_14`, Q10D-25 |
| 3b | Neon re-check | `closing::cancelled` ignores `swept` | Fixed in the step-end round (Q10D-28) |
| 3c | Neon | M the accepted carve-out sat only in Changes and contradicted the Who-writes rule | Adopted in code: a non-loss `apply_values` answer on a swept block reinserts the booking |
| 3c | Neon | minors (wording, density, indentation) | Adopted |
| step end | Astra | M1 a detached two-channel configure applies channel 1 after the sweep | A fence (close admission before the sweep) was tried and FAILed both re-checks (Opus, Neon: the refusal answers `lost: true`, so a woken owner publishes `DEVICE_LOST` for a healthy device). Owner decided (2026-12-15): kept as behaviour — a wedged owner may finish its configure, begins nothing after it, writes no row; UR-16/UR-28d say so; `q10d_15` pins it |
| step end | Astra, Neon | the no-slot `cancelled` path ignores `swept` | Fixed, Q10D-28 |
| step end | Astra, Neon | halt-pop vs sweep race (`lost` instead of `cancelled`) | Fixed: `pop_list` notes `slot.halted`; `q10d_16`, Q10D-27 |
| step end | Astra | `replay_play_marked_of`, `Played` public | `pub(crate)` |
| step end | Astra | `assert_pinned` vacuous with no lease | Tightened (no rows or one per port) |
| step end | Neon | a wedged `time_now` in `issue()` before the first play writes `stop`, not `cancelled` | Accepted: the device was not lost and a lease may have been handed; `stop` is the settlement cause UR-28d names |
| step end | Neon | nits (redundant `write_issue_rows`, duplicate `swept` check, `q10d_01b` debug runtime) | Not changed (no behaviour) |
| fix re-check 2 | Neon | PASS; spec nits (one closing *Test:*, "received" wording, cleanup's `mark_lost`) | Adopted |
| fix re-check 2 | Neon | pre-existing: a detached owner waking after cleanup's `mark_lost` (UR-29a) is refused with `lost: true` and publishes a loss | Pre-existing (before 8c-3); not changed here |

Mutation: `remote_mutate.py all` before the step-end round: 5977/5978, the only survivor phase7/G09 (known). Rows added: Q10D-01..25, 27, 28 (26 removed with the fence); RP2B-198 re-anchored. Bench verification of the fix (emulated cuts during a repeat) is pending, at the owner's next bench day.
