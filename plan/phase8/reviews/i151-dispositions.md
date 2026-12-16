# #151 — dispositions (orchestrator, 2026-12-16)

`mech:per-run-list-unbounded` (already counted in the ledger; note 55's answer: bound each per-Run list by the binding's `record_rows_per_kind` and count what is not kept). Not risky (the queue's order and membership do not change). Design: [i151-design.md](i151-design.md) (Opus; UHD 4.10's FPGA checks a device burst's time at its start only, so today's naming is right and small; the list grows only on a long on-time chain until its ACK). Owner (2026-12-16): one device burst names at most the first N joined Kernel bursts, N = `record_rows_per_kind` (default 1000); the rest are counted in `stats.tx_late_unnamed`; "+k joined" rejected. Plan: [i151-brief.md](i151-brief.md), [i151-test-plan.md](i151-test-plan.md).

Every new test failed on the old code; rows I151-1..7 killed in a scratch copy; P350 re-anchored on the changed constructor. No schema covers the Provider sections; MockRadio unchanged (it emits no `late_at_device`; no parity test compares stats keys). KL-45 and KL-46 say only what the decision implies.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| code | Neon (PASS) | nit: KL-45's "the first N" does not say what N is | Now "the first `record_rows_per_kind`" |
| code | Opus (PASS) | m1: same as Neon's; m2: the name `i151_at_most_n_joins_are_named_and_nothing_is_counted` contradicts its last case (k = N+1 counts 1); m3: UR-28's "keeps at most N joined entries" describes memory | m1 done; m2 renamed `i151_up_to_n_joins_are_named_and_one_more_is_counted` everywhere (UR-28, KL-45, rows I151-2/5, test plan); m3 kept (it states the bound the rule promises) |

Implementer: DeepSeek V4.1 Flash from the Opus-drafted plan; code passed both reviews on the first round.
