**Verdict — CHANGE (major).** Keep the settled Q10 direction. The shared closing state is feasible, but the brief overstates its RF guarantee and misses several ownership transitions.

The six independent failure scenarios are recorded above, before I read the brief. This review is read-only.

## Decisions

| Decision | Verdict | Finding |
|---|---|---|
| D1 shared state | **CHANGE major** | VERIFIED `tx.rs:504–565, 944–986`. Slot insertion and removal must cover configure loss, unstarted refusal and cancellation. Preserve the per-port lease ordinal so an in-flight second port cannot advance `obs` twice. |
| D2 exactly once | **CHANGE major** | VERIFIED `tx.rs:695–701, 1021, 1227–1236`. Claim/write/remove under one lock works for closing. The independent upload and issue writers, and subsequent `observe`/feed, also need claim-aware serialization. |
| D3 burst record | **OK** | VERIFIED `obs.rs:29–92`, `tx.rs:1188–1217, 1294–1304`. The stop needs access to already-fed tracker state and outstanding headers. Moving both is justified. Preserve stream lifetime, header boundaries, lateness and stats. |
| D4 cases | **CHANGE major** | VERIFIED `tx.rs:436–461, 1317–1326`, UR-28d `:560`. A halt received before loss cancels an uploading/held booking. `core.is_lost()` alone selects the wrong cause. |
| D5 placement | **CHANGE minor** | VERIFIED `mod.rs:515, 545–597, 963–993`. Placement is sound. A panicked owner can join without executing shutdown, invalidating the proposed debug assertion. Account for UR-16 panic explicitly. |
| D6 lease exclusion | **CHANGE major** | VERIFIED `tx.rs:1111–1126`, `owner_tests.rs:3128–3145`. Preventing subsequent plays is necessary. A play already underway can start untimed after the chain runs dry. Its nominal end cannot guarantee the RF bound. |

**Lock audit — OK, VERIFIED.** Configure releases streams before `apply` (`tx.rs:573–577`, `core.rs:1372–1374`). Upload, restart, issue, running, zero-close and STOP release their block/streams guards before device calls (`tx.rs:625–684, 785–808, 994–1013, 1036–1094, 1374–1426, 1450–1482`). Drain holds its separate gate across UHD, acquiring the block afterward (`block.rs:142–149`). Stop needs no drain gate. Preserve block → `rec` ordering and avoid reacquiring the block inside `close`.

## Sequences

References are to brief lines 140–149.

| Sequence | Verdict | Evidence |
|---|---|---|
| S1 | OK | VERIFIED bench finding 1 and `mod.rs:584–587`. |
| S2 | CHANGE major | INFERRED actual RF end. Include the delayed untimed refill case above. |
| S3 | OK | VERIFIED `mod.rs:955–965`. Assert which writer won. |
| S4 | OK | VERIFIED `tx.rs:1248–1256`. Individual rows use each port’s confirmation, the record uses their maximum. |
| S5 | CHANGE major | VERIFIED pre-loss halt exception above. |
| S6 | CHANGE major | VERIFIED `call.rs:34–40, 78–82`. Distinguish pre-admission refusal from a possibly accepted head. |
| S7 | OK | VERIFIED `owner_tests.rs:4136–4158`. Also exercise actual stop routing. |
| S8 | CHANGE major | VERIFIED late refill risk. Include a loss published between claim and cleanup. |
| S9 | OK | VERIFIED idle has no active booking. |
| S10 | CHANGE minor | INFERRED stale-slot test needs a close **between** bookings, before replacement can hide it. |

## Test plan and bench

- **CHANGE major** `brief:157–160`. `replay_call_checked` precedes Bundle admission, and `replay_play` precedes even the loss check. Publishing loss there forces refusal. `q10d_03` would reward counting a known-unhanded command, contradicting `rp2b_md09` (`owner_tests.rs:4196–4223`) and UR-29 `:569`. Use an admitted-call hook plus separate refusal cases.
- **CHANGE major** `brief:157–187`. Both differential arms share the new `close`. A common missing lease update can pass both. Pin independent expected ticks, sample counts, causes and issue-port sets. `q10d_08` can survive Q10D-11 through replacement. Q10D-12 requires the post-Stop `TimeError` path (`owner_tests.rs:3896`), since ordinary late settlement already initializes `late` (`tx.rs:1363`).
- **OK with additions** `q10d_02,04–07,09,10`. Check the live `rec.bursts` and stats after release, including a successful late call. Immutable copied sections alone cannot detect late writes (`mod.rs:599–606`). `q10d_10` and `q10d_09(ii)` can pass without the stop fix. Retain `09(i)` as the decisive integration test.
- **CHANGE major** `brief:198–203`. VERIFIED `end_tick` is a device-root tick (`tx.rs:973`, `core.rs:249`). Termination supplies a paired timestamp (`ending.rs:127–165`), but projection onto monitor UTC remains INFERRED. Validate root/rate and measurement uncertainty separately. `results/rfstop-drop-tx.jsonl:1` already shows 33.8 ms spacing and 3.273 s Run end. The proposed 33 ms and 2.7 s thresholds reject baseline evidence. Only A is monitored.

## Required CHANGEs, highest priority first

1. Resolve the delayed in-flight RF bound and distinguish admission from refusal.
2. Preserve pre-loss halt precedence and serialize every closing-related writer through the claim.
3. Add independent expected-value tests, late-return races and mutation-specific killers.
4. Correct bench acceptance thresholds and clock uncertainty.
5. Cover joined panics and stale-slot replacement.