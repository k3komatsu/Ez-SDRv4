# #156 — dispositions (orchestrator, 2026-12-16)

`mech:radio-rule-implemented-twice`, not risky. Found by the pre-freeze rule sweep: the UHD Module stamped transmit `TIME_ERROR`, tickless `TX_UNDERFLOW` and Replay endings in the primary root after the stream's SampleClock existed; RM-11 and MockRadio use the stream's clock. Owner (2026-12-16): the UHD Module follows RM-11, RM-11 is not relaxed. The orchestrator put the receive stream's `LATE_COMMAND` after a block registered its clock (site F) in scope, the same rule. Plan by Opus: [i156-brief.md](i156-brief.md), [i156-test-plan.md](i156-test-plan.md).

Fix: one `Core::event_time(clock, t)` (the Kernel's conversion, floored to the sample at or before `t`, as MockRadio's `now_tx`), used at the six sites; the root only while a stream has no clock; an ended clock stays the clock. Every new assertion and the Mock↔UHD parity case failed on the old code; rows I156-1..9 killed in a scratch copy; rows T06, T32, T33, P451 and RP2B-222 retargeted (Opus ran four of them: same asserts as before).

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| code | Opus (PASS) | minors: the parity case checks UHD within one sample of its estimated decision, not the floor rule; T32/T33's mutant text is long | Kept: the UHD decision instant is only estimated (the plan's choice); the rows are correct |
| code | Neon (PASS) | minors: T32/T33 also mutate the tickless fallback; the #156 Changes row sat above the sweep's row | Kept (the ticked assertion fails first); row moved last |

Implementer: DeepSeek V4.1 Flash from the Opus-drafted plan; code passed both reviews on the first round.
