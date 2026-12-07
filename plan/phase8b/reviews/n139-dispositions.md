# #139 — dispositions (2026-12-07)

The fix: at more than one device, `Bundle::tx_async` on a stream no device opened is passed to device 0, which answers as at one device (UR-33: no report); every other call on such a stream stays refused (design/18 UR-2; brief: [n139-brief.md](n139-brief.md)). Implementer: a Sonnet subagent (failing first: `tx_errors` 20 052 in the N = 2 Fake Run before the fix). Self-review waived (small, not risky). Reviews: an Opus reviewer (effort high) and Gemini 4 Neon high, side by side, read-only, each writing its own failure scenarios first (Sol not spent on a one-line fix: decided by the orchestrator). Mutation row `N139-TXASYNC-UNOPENED` killed on sim02 (after the final anchor too).

| # | Source | Severity | Finding | Disposition |
|---|---|---|---|---|
| 1 | Opus, Neon | minor | The integration test's "no `tx_async` rejection" check read `rejections()`, which keeps only rows with a `reason`; the `tx_async` note has `call` and `error`, so the check passed vacuously | Fixed: the test reads `rejected` rows by `call` (as the existing `tx_async` test does) |
| 2 | Opus | minor | The new code comment said leaf 0 answers with "UR-33's wait"; only the FakeDevice waits, `UhdDevice` answers at once | Fixed: "answers as at one leaf (UR-33: no report)" |
| 3 | Neon | note | `leaf_of(..).unwrap_or(0)` carries a redundant one-leaf branch; `stream_device(..).unwrap_or(0)` says the fallback directly | Adopted; the row's anchor follows |
| 4 | Opus | note | At shutdown on hardware the 100 ms report window spins without sleeping, because `UhdDevice` answers `Ok(None)` at once; N = 1 already does, the fix extends it to N = 2 | Accepted, not changed (harmless, bounded by the window) |
| 5 | Opus | note | The "no leaf → device 0" fallback is now in three places (`leaf_of` at one leaf, `tx_async`, `close`'s one-leaf case), each with its reason | Accepted, not changed |
| 6 | Neon | note | Admission on an unopened `tx_async` at N = 2 is not pinned by a test (structurally by `call`'s `admit`) | Accepted, not changed: `call` is the one path every leaf call takes, and its admission is pinned by the existing closed-Bundle tests |
| 7 | Neon | note | A direct `Bundle` caller that reopens a stream id on another leaf without closing it would leave a streamer on leaf 0 that `tx_async` then reads | Pre-existing and unreachable through the Provider (a stream's channels are fixed for a Run, `cleanup` closes every stream); not changed |

Mechanism: none — one function's refusal list put the report read with the calls that act on a stream, where the one-device path already answered it; not a recurring design mechanism (decided by the orchestrator). All dispositions decided by the orchestrator.
