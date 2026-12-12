**FAIL — one major, five minors.** Reviewed `038281b6 → 9bb249e3` read-only, including AGENTS §9 and dispositions D1–D9.

### Major

**M1 — An unusable port can override a published loss.** `provider/replay/tx.rs:378–386,514–529,793–799,809–829`

1. Stream A has an unread booking. Its owner passes the initial `is_lost()` check and pauses before `read_list`.
2. Stream B's send fails with `reached: true`. `set_unclear` marks its port unusable, then its restart answers lost. B publishes the loss.
3. A resumes, reads its booking and enters `begin`. The unusable-port branch calls `refuse_unstarted` before checking loss.

**Observed by inspection:** A gets an R5 `COMMAND_REJECTED` and `cancelled` end rows. Shutdown has nothing left to report. R4 requires a `Provider::stop` cancellation for this pending booking.

The same race exists for Held A after `issue_edge` reads the time but before `unusable_port()`. Its refusal precedes the locked halt/loss check, so it can also defeat a queued Stop or replace the required `lost` rows.

Check halt/loss precedence under `streams` before committing either refusal. Add deterministic regressions using the existing lock hooks. Preserve D4 for uploads genuinely refused before cleanup discovers loss.

### Minors

| Finding | Evidence |
|---|---|
| **m1. Post-loss Stop still changes accounting.** | `control.rs:491–510,568–579` suppresses only `halt_bounded`. It still removes Replay admissions, changes the booking record and emits `tx_stop_applied`, incrementing `tx_stops_applied`. D2 explicitly covers the list, but the resulting Manifest deserves clarification against UR-30. |
| **m2. R8 runs the Stop case twice.** | `owner_tests.rs:4826–4830` uses `name.contains("Stop")`, true even for `"a begun booking, no Stop"`. Use an explicit boolean. R5 separately covers two no-Stop passes. |
| **m3. Several test assertions understate their claims.** | R3's first-play case queues no Stop (`4569–4583`). R7b checks the Action id but omits the refusal text and kind (`4725`). D1 accepts zero end rows through `.all()` (`4771`). D2 exercises no unread booking despite its comment (`4780–4790`). |
| **m4. R6's ownership checks miss B1.** | `4629–4638,4655–4665` take `weaks()` after B1 has moved to `active`. The helper examines unread bookings only. Capture B1 before its first pass and assert the expected number of references. |
| **m5. Mutation and maintenance duplication.** | `I148-4` and `N55B-123` remove exactly the same drain. Retarget one to the internal `lose` path. `I148-1` and `-6` also carry unnecessary anchor context. The new `unissued_at_loss` flag and separate shutdown reporting (`tx.rs:277,365–374,1288–1291`) could instead return the unissued booking to the held list after writing its loss rows, leaving one shutdown cancellation path. |

### Specification and gate

- **UR-26 / UR-28d** correctly describe the ordinary halt, loss, issued-booking and rollback paths. M1 violates their cancellation precedence. UR-26's “first configure whose cleanup answers lost” is misleading. A configure answering lost restores the booking, while a non-loss configure refusal has no restart cleanup (`tx.rs:536–546`).
- **Mutations:** The saved `full-mut/run.log` records all 17 I148 rows and all five re-anchored rows killed. The full gate remains **5830/5831**, with `phase7/G09` surviving (`run.log:6160–6161,11749–11750`). That survivor concerns `drain_and_react`, outside this diff.

No edits, builds, formatting or mutation execution performed.