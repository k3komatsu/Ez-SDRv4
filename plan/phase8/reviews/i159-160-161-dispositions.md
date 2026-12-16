# #159, #160, #161 — dispositions (orchestrator, 2026-12-16)

Three small findings of the pre-freeze rule sweep (specs 07–18), fixed together; `mech: none` on each (a one-off message clause, literal conformance, a promised method never written). Not risky. Implementer: DeepSeek V4.1 Flash from the issues' decided fixes (owner for #161: add `Rx.pieces`, EA-17g/EA-16 not narrowed).

- #159: MR-31's refusal names the maximum of the clause that failed, transmit first.
- #160 (a) the UHD description's `min_command_lead` is absent for a zero lead (RM-6, as MockRadio; the Kernel reads absent as zero); (b) a lost `TxAsyncFails` fault marks the Fake gone and lost before answering (UR-2); (c) `Bundle::set_subdev_spec_of` drops that device's streams in that direction after the set succeeds (UR-2, UR-33); (d) `capture_memory` refuses a `numpy.timedelta64` with EA-16's `Error` (EA-17b).
- #161: `Rx.pieces(handle, timeout=None)` delegates to `Output.pieces`.

Every new test failed on the old code at its claimed assertion; rows SM-1..6 killed in a scratch copy; rows N101-11 and N73S4-24 retargeted to unchanged conditions.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| code | Opus (PASS) | minor: several Test lines do not name the new tests | Added to UR-2, UR-33 and EA-17b by the orchestrator (EA-17g's line names the `Pieces` class, which holds the new tests; MR-31's test was extended, already named) |
| code | Neon (PASS) | minors: EA-17b's Test line; `Rx.pieces` tests do not exercise `timeout=None` | Test line added; the default timeout is `Output.pieces`'s own code, pinned by its tests |
