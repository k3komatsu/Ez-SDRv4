# 8c-3 Q10 on a detached owner — brief and test plan (rev 3, 2026-12-15)

Implementation: the worktree `/home/komatsu/local_work/Ez-SDRv4-bench`, branch `work/8c3` (local, never pushed); line numbers below are at `main` `6d95ad22`. Read AGENTS.md first (§2 spec format, §6, §7, §9). Records go to `~/.cache/ezsdr-fixes/2026-12-15-8c3-q10/` (outside the tree).

**Rev 2** folds in the step-3 plan reviews: Astra `q10-plan-astra.md`, Neon `q10-plan-neon.md`, and the orchestrator's adjudication of the same day. The table at the end (§10) maps each item to its section. Rev 1 was replaced in place.

**Rev 3** folds in the one narrow re-check: Opus `q10-recheck-opus.md` (PASS, minors 1–5) and Neon `q10-recheck-neon.md` (FAIL on the test plan only; D1–D6 sound). The items left open are shown by failing-first tests in sub-step 3a (marked **F** in §5). §9 splits the work into sub-steps. The table in §10 maps the items to their sections.

## 0. What and why

**Finding (VERIFIED on hardware 2026-12-15, [bench record](../../../bench/2026-12-15-8c3/README.md) finding 1).**
- When the 10 GbE link is cut during a Replay repeat, the receive side publishes `DEVICE_LOST` (UR-29).
- The transmit owner `uhd-tx-s<k>` is inside a UHD call on the dead link at that moment. The `rejected` rows show `replay_drain` / `replay_owner_error` with `uhd_usrp_get_time_now: … OpTimeout`, about 1 s a call, chained.
- `Provider::stop`'s 1 s join therefore leaves it detached. The join stages are UR-16's, written out in UR-26's stop paragraph (`design/18-uhd-radio.md:508`).
- Result, in 14 of 15 cuts: `ezsdr.radio.uhd.replay` keeps its `upload` and `issue` rows but has no `end` rows, and `bursts` has no record.
- In the one run where the owner saw the loss in time, `enter_lost` -> `write_end` wrote `cause: lost`, `end_kind: expected` and the record.

**Owner direction (2026-12-15, [decisions](../01-replay-decisions.md) last entry; settled).** Keep Q10. The owner keeps, in shared state, what Q10's expected end needs at each lease it hands over. For an owner the stop left detached, the stop writes the `end` rows. Rejected: narrowing Q10 with a KL entry; a longer join.

**What does not change.** Q10's definition stays as it is: `expected` is the nominal end of the last command handed over. That includes, as today, a play whose call its device answered lost with `reached: true`, and from now on also a play whose call was admitted and has not returned.

**Residual (unchanged by this step, INFERRED; for the spec's Changes row).** A command accepted after the chain ran dry starts untimed (R3.5). It can radiate past its nominal end by its start delay, which is bounded by the call's latency. This holds equally for an in-time loss. The written end is therefore Q10's record of what was handed over, not a bound on the RF.

**Risk: risky** (AGENTS §9 step 1). The step changes lifecycle and thread ownership: a record that only the owner thread wrote is now also written by `Provider::stop`, for a thread that may still be running.

## 1. Tree facts the plan stands on (VERIFIED unless marked)

1. **Rows and the record come from one owner function.** `write_end` (`provider/replay/tx.rs:1242-1306`) writes one `end` row per port: `cause`, `radiated`, `end_tick` + `end_kind` (observed only when every radiating port has `ended_at`, else the port's max lease `end`), `error_tick`, `since_last_refill_ns`, `confirmed_until` (the block's `valid_until`), and `ports`. It then closes `active.obs` (`obs.rs:79-92`), feeds the headers through `feed` (`tx.rs:1188-1225`) and pushes `BurstTracker::stop`'s record (`:1299-1304`).
   - `feed` reads `held.open`, `active.late` and `held.target`, the stream's tracker, and `rec.stats` `tx_bursts`/`tx_samples`.
   - No record is made for `Cancelled`, for a settle with cause `Cancelled`, or for a partial issue (`phase == Issuing` with fewer radiating ports than ports, `:1283-1286`).
2. **The other writers.**
   - `cancelled_rows` (`:1309-1313`) writes the `radiated: false` rows.
   - `write_issue_rows` (`:1227-1239`) writes once per booking, for the ports that accepted a command. `issued_at` is set at round 0, port 0 (`:1009-1012`).
   - The `upload` row (`:697-699`).
   - `enter_lost` (`:1317-1340`) first runs `drain_lost` (`:436-461`): halts received before the loss cancel an Uploading/Held booking as `cancelled`, reported by `cancel_begun_at_loss` (`:453-462`). Then: Held/Uploading -> `cancelled_rows(Lost)` and the booking back to the list; Issuing -> issue rows, then `write_end(Lost)`; Issued/Live/Settling -> `write_end(Lost, settle.error_tick, settle.late)`.
   - `shutdown` (`:320-350`) passes up to 800 ms (`:41`), reading its list. When the bound runs out: Held/Uploading -> `cancelled_rows(Cancelled)`; issued -> `write_end(settle.cause or Stop, …)`.
3. **The expected end's inputs.**
   - `record_lease` (`:972-988`) appends to `PortRec.accepted`, bumps `rec.leases`, and calls `obs.issued` only when `rec.leases > obs.count()` (`:983-986`). That keeps two ports from advancing the stream's span twice. It runs after the play returns, and on a lost answer with `reached: true` (`play_lease`, `:944-970`).
   - `ended_at` is set at `:1078` (dry UNDERFLOW in `running`), `:1474` (dry UNDERFLOW in `settle_step`, `rp2b_m8`) and `:1481` (STOP UNDERFLOW). `refilled_after` at `:1121`.
   - `settle.late` is set at `:1492`, the post-Stop `TimeError` (`rp2b_k17`). `begin_settle` (`:1359-1368`) initializes `late` only for `LateRadiated` (`:1363`).
   - A claim-time move rewrites `held.k` and `obs` (`:870-874`).
4. **Booking lifetime.** `begin` takes the booking from `held` at `:504` and makes `self.active = Some(..)` only at `:546`. In between: `order == None` returns (`:507`); halt or loss puts it back (`:518-521`); refusals write `cancelled_rows` directly (`:524-527`, NO_UPLOAD `:526`); `apply_values` (a device call, `:530`) returns a loss with the booking back in the list and **no rows** (`:531-534`), or writes `cancelled_rows` (`:536`).
5. **Admission.**
   - `ReplayCall::run` checks the loss flag, fires the `replay_call_checked` probe, then calls the `Bundle` (`call.rs:34-41`). `ReplayCall::play` fires the `replay_play` probe before even that check (`:78-82`).
   - `Bundle::call` admits and only then runs the leaf closure (`bundle.rs:121-124`). A refused admission answers `reached: false` (`:102-111`).
   - So a loss published in either probe makes a known-unhanded call (`rp2b_s11b`, `rp2b_md09`, UR-29 `:569`).
   - The spy's `on_call` hook and `stop_before` gate run inside the leaf, i.e. after admission (`test_support.rs:1606-1612, 1651-1660`).
   - **Exception:** `ReplaySpy::time_now` calls only `scripted`, skipping `enter` and its hooks (`test_support.rs:1731-1734`). So `on_call`/`stop_before("time_now")` do not fire today, and a check placed in `enter` misses `time_now`. 3a fixes the seam (§9).
   - The leaf checks for a loss again, under its own control mutex (`uhd.rs:587-592`; the Fake `fake_replay.rs:762`). A loss landing after admission but before that check is answered `lost`, `reached: false`, and `play_lease` treats it as not handed over (`tx.rs:948-955`).
6. **Where rows go and the seal.** `Core::replay_row` pushes to `core.rec.replay` (`core.rs:1172-1175`). `cleanup` -> `write_sections` copies `rec.written()` once (`mod.rs:599-606`, `records.rs:145-187`). A row pushed later never reaches the Manifest, but it does change the live `rec` that tests read.
7. **The join.**
   - `join_stage` records `{thread, "did not join within 1 s; left detached"}` and inserts the name into `self.detached` (`mod.rs:584-587`).
   - `stop` (`:924-970`) runs the uhd-control, tx (`tx_name(k)`, `:121`) and rx stages, then writes the `segments` record (`:965-967`).
   - A thread body that panics is caught. It records `{thread, "panicked"}` and publishes the loss (`mod.rs:514-518`, UR-16). Its handle then ends and is **joined** without its `shutdown` having run.
8. **Locks.**
   - No Provider lock is held across a device call. A drain holds only its gate (`block.rs:139-147`, both reviews' audits).
   - Order: `streams` -> `rec` (`core.rs:274`), and block -> `rec` (`block.rs:146-149`). This step adds block under `streams`: `drop_late`/`leave_ledger` run under `streams` (`tx.rs:868, 877, 732-745`) and remove the slot there. The whole order is therefore **`streams` -> block -> `rec`**, and the block is never held while `streams` is taken.
   - After a loss, no call reaches a leaf (UR-29 Admission, `call.rs:35`).
   - Without a loss, a woken owner continues its pass, and can refill (`tx.rs:1096-1138`) before it reads `Shutdown` (`:292-302`).
9. **Clock of `end_tick` (VERIFIED, Neon).** `end_tick` is a 200 MHz device-root tick (`tx.rs:973`), on the same root as the termination's `at` (`ending.rs:127-165`, `authority.rs:249`), whose `host_utc_nanos` pairs it with wall time.

## 2. Decisions

### D1 — The shared state: a per-stream `Closing` in the stream's device's `ReplayBlock`

**Recommendation.** `ReplayBlock` (`block.rs:56-72`) gains `closing: BTreeMap<usize /*stream*/, Closing>`, and each Replay stream's `BurstTracker` moves into it (`trackers: BTreeMap<usize, BurstTracker>`, created where `ReplayTx::new` creates it now, `tx.rs:289`). `Closing` holds what the end of the current booking reads:
- per port: `port`, `leases` (the count of commands accepted), `last_lease_end: Option<i64>` (equivalent to `radiated`), `ended_at`, `refilled_after`;
- `in_flight: Option<(port index, lease ordinal = leases + 1, start, end, num)>`: an **admitted** lease play whose call has not returned (D2a);
- `issuing`, `issued`;
- the issue-row inputs (`at`, `issued_at` from `:1011`, `hold_ns`) and `issue_rows_written`;
- `settle: Option<(Cause, error_tick, late)>`;
- the record inputs: `at_k`, `held.open` (Copy), `held.target`, the claim lateness, `clock`, the channel count, and `obs: Observed` (moved out of `Active`);
- `claimed: bool`.

**Lifetime.**
- Created where `self.active = Some(..)` is set (`tx.rs:546`).
- The pre-`Active` paths (`:507`, `:518-521`, `:524-527`, `:531-536`) keep writing their rows directly as now and leave no slot. So a detached `apply_values` matches the in-time loss there (no rows, booking back in the list).
- Removed by the owner's own end, every path: `write_end`, `cancelled_rows` after `:546`, a post-`Active` `issue_refused` (`:1343-1352`), and `cancel_in`/`drop_late`.

**Every closing-related writer goes through the slot, under one block-lock section, and is a no-op once `claimed`.** A section makes no device call and never takes `streams` (it may run under `streams`, by the order in fact 8).

| Owner transition | Slot section | Site |
|---|---|---|
| booking becomes `Active` | insert a fresh `Closing`. Over a **claimed tombstone** nothing is inserted: the booking is not begun and stays in the list for the shutdown (UR-26) | `:546` |
| `upload` row | write only if not claimed | `:697-699` |
| claim-time move | `at_k`, `obs`, claim lateness | after `drop(streams)`, `:884` |
| issue: round 0 port 0 / end | `issuing`, `at`, `issued_at`; then `issued`, `issuing = false` | `:1009-1012`, `:1021-1022` |
| lease play admitted | D2a's mark | the leaf closure of the new `Bundle` play variant |
| lease recorded (incl. a lost answer with `reached`) | `leases`, `last_lease_end`, `obs.issued` if the ordinal > `obs.count()`, clear `in_flight` | `record_lease` |
| play not taken (refused before admission; the leaf's own loss check, `lost && !reached`; `QueueFull`; any other error) | clear `in_flight` | `play_lease` (`tx.rs:948-955`: the `lost && !reached` branch clears too) |
| `ended_at`, `refilled_after`, `settle.late` set | mirror | `:1078`, `:1474`, `:1481`, `:1121`, `:1492` |
| settlement begins | `settle` | `begin_settle` |
| headers fed | `obs.due` -> tracker -> `rec.bursts`/`rec.stats` | `observe`/`feed` |
| issue rows written | the rows and the flag | `write_issue_rows` |
| the owner's end | claim + write + remove (D2) | `write_end`/`cancelled_rows`/`issue_refused` |

**Rejected.**
- (a) A snapshot of finished JSON rows. The record cannot be precomputed without consuming the tracker, and a snapshot is stale inside a pass.
- (b) Mirroring all of `PortRec`: two copies of the lease history read by different paths (`mech:planned-state-read-as-actual`).
- (c) A new `Arc<Mutex<…>>` per stream: a new lock and lock order, where the block already has per-stream maps and a reader at teardown (`mod.rs:990`).

### D2 — Exactly once: claim, write and remove in one section

**Recommendation.** One function, `close(core, device, k, by)`, replaces the bodies of `write_end`, the post-`Active` `cancelled_rows` and the issue-row half of `enter_lost`. In one block-lock section it:
1. takes stream `k`'s `Closing`; if there is none, or it is claimed, it writes nothing;
2. writes the `issue` rows (for the ports with a lease or an admitted in-flight play) if the booking is issued or issuing and they are not written yet;
3. writes the `end` rows by `write_end`'s rule, counting `in_flight` as handed over;
4. feeds the closing headers and pushes the record, unless the booking is cancelled or a partial issue. `obs.issued` for the in-flight play only when its ordinal is above `obs.count()`.

For an owner end it then removes the slot. For the stop it leaves a **claimed tombstone**, and a late owner's `close` returns at step 1 without deleting it. The tombstone is what keeps D6's refusal and the `:546` insert rule in force for the rest of the Run.
- The stop takes the block lock, so it waits only for an owner section, which makes no device call. When it leaves, every row the owner wrote is in `rec`, before the seal.
- **A late owner** (one that wakes after the claim) goes on as now, but every closing writer above is a no-op: no `upload`/`issue`/`end` row, no header, no record, no `tx_bursts`/`tx_samples`.
- Other effects are unchanged and harmless:
  - `give_back` is inert once `streams.ended` (`tx.rs:590-592`).
  - `set_unconfirmed`/`set_unusable` after cleanup touch a block nobody reads.
  - Its `rejected` notes (`replay_owner_error`) are true statements about its calls and stay.
- **After the seal** nothing closing-related is written, because every open slot is claimed before `write_sections` (D5).

**D2a — the in-flight mark is taken once the `Bundle` admits the call.**
- `Bundle::call` stays unchanged (`bundle.rs:121-124`).
- A new `Bundle` play variant (`replay_play_marked_of(i, play, mark)`, beside `replay_play_of`, `:563`) passes `replay_call` a leaf closure. The closure runs `mark()` first, then either returns the non-error outcome `Played::Claimed` or calls `leaf.replay_play(play)`, mapped to `Played::Queued`/`Played::Full`.
- `ReplayCall` gains the matching variant. "Claimed" is **not** a `DeviceError`: as one it would be stamped (`bundle.rs:71-84`), become a `replay_owner_error` row through `guard`/`lose` (`tx.rs:385-401`), and reach `issue_refused` inside `issue()` (`:1017`), which D6 forbids.
- `mark()` is the slot section. If the slot is absent or claimed, it answers claimed (D6). Otherwise it sets `in_flight`, releases the block, and the leaf is called.
- Consequences:
  - A call refused before admission (the loss flag, the `Bundle` latch, the probes) never marks, so a known-unhanded command is never counted (`rp2b_md09`, UR-29 kept).
  - The claim and the mark are ordered by the block lock: either the mark lands first (counted, the call goes) or the claim does (no call).
  - Admission is one atomic load and `replay_call` checks only the index (`bundle.rs:102-111, 578-583`), so the closure runs under no `Bundle` or leaf lock (VERIFIED, Opus) and `mech:supplied-callback-under-lock` does not arise.
- **Known overcount (Opus minor 1, INFERRED window).** The mark precedes the leaf's own loss check (fact 5).
  - The window is real when another stream's owner on the same device holds `h.control` inside a hung native call (`tx.rs:1050`).
  - If the stop claims after the mark and before the leaf answers `lost, reached: false`, the play is counted: the record overstates by one lease and never understates.
  - If the owner sees that answer first, `play_lease` clears the mark and nothing is counted.
  - This goes into the Changes-row note.

**Rejected.**
- (a) No claim, with the late owner checking `streams.ended`: it races the stop's write.
- (b) Take under the lock and write outside it: the seal can come between the take and the owner's write.
- (c) Mark before the call in the owner: counts a call that admission then refuses (Astra).
- (d) Mark in `Bundle::call` itself: it changes every other caller (Opus minor 2).

### D3 — The burst record: the stop writes it too

**Recommendation.** The record goes through the same `close`. Q10 has one rule for rows and record (`tx.rs:1249`, UR-28d **Loss**), and the bench lost both. Moving `obs` and the tracker into the slot makes it possible; both reviews found this OK.
- Cost: `observe`/`feed` take the block lock once per turn.

**Rejected alternative (an owner point only if chosen):** rows only. It narrows Q10's "one rule for rows and record" and needs a KNOWN_LIMITATIONS line; the diff would be about a third smaller.

### D4 — Cases and the cause: the in-time path's order, mirrored

**The stop's cause, in the in-time order.**
- **The device is lost.**
  - An Uploading/Held booking whose stream's list still holds an unread halt (`book.list.halted()`, `staging.rs:712`; after a loss no halt is pushed, `tx.rs:341`, so any queued halt was received before it) -> `cancelled`, as `drain_lost` -> `cancel_begun_at_loss` would.
  - Other Uploading/Held -> `lost`.
  - Issuing/issued/Settling -> `lost` (a halt changes nothing there, `:454`).
  - The stop only peeks at the list and never consumes it, so the list keeps one reader. It peeks under `streams`, drops it, then takes the block (fact 8). Never under the block.
  - Peek and claim are separate, and that is safe: after a loss no halt is pushed (`tx.rs:341`), and an owner that consumes the halt in between wins the claim with the same `cancelled` rows.
  - **Preemption race (Neon, accepted).** The owner may have consumed the halt in `drain_lost`'s `book.read()` (`tx.rs:438`) and not yet reached `cancel_begun_at_loss` (`:459`) when the stop peeks. Then `halted()` is false and the stop writes `lost`, `radiated: false`, where the in-time path writes `cancelled`, `radiated: false`; the owner's later rows are no-ops.
    - This is acceptable: the window holds no device call, only thread preemption between two lock sections, so it lasts microseconds against the seconds of the joins (INFERRED). And both rows say nothing radiated, so only the label differs.
    - No test (it cannot be made deterministic without a probe in the window, and adding one is not worth it).
- **No loss (a wedged owner).** The shutdown's rule: Uploading/Held -> `cancelled` (`Provider::stop`'s halt is always queued); issued -> `settle.cause` if settling, else `stop`.

| Case | Stop's rows for a detached/panicked owner | Record |
|---|---|---|
| Loss, Issued/Live (bench target) | `lost`, `expected` to the last lease end per port, an admitted in-flight play included | yes |
| Loss, Settling (incl. after `Provider::stop`'s halt) | `lost`; `observed` if every radiating port confirmed (owner 2026-12-10), else `expected` | yes |
| Loss, late repeat | `lost`, `error_tick`; record from the error sample | yes |
| Loss, Uploading/Held | `radiated: false`, `lost`, or `cancelled` when a halt was received first; no issue row | no |
| Loss, Issuing (partial) | issue rows for the ports with a lease or an admitted play; end rows | no if partial |
| Two ports | one row per port, `ports`; the record counts each command once (lease ordinal) | yes |
| Two devices (KL-49) | per stream, from that stream's device's block; streams that wrote their own have no slot | per stream |
| No repeat / pre-`Active` | no slot: nothing | — |
| Wedged, no loss | the shutdown rule above; `since_last_refill_ns` for `starved` | as shutdown |
| A loss published after the claim (no-loss case) | rows keep the cause chosen at the claim (`stop`); nothing is rewritten | — |

**Orchestrator decision (reversible):** include the wedged-without-loss case.

**Not changed:** UR-26's cancellation reports. A detached owner's begun booking, including a halted one written `cancelled` here, and its list's held bookings still get no report after a loss (`tx.rs:358-362` runs only in the owner). One rule for those reports is #148's (`mech:radio-rule-implemented-twice`). See §8.

### D5 — Placement: in `Provider::stop`, after the receive stage, before `segments`; every open slot

**Recommendation.** In `stop` (`mod.rs:964`, before `lock(&core.streams).record(&core)`), on a Replay radio, close every slot still open in every block.
- A joined owner that ran `shutdown` has none. Only a detached owner, or one whose body panicked and was joined without `shutdown` (fact 7, UR-16: the panic has already published the loss, so its cause is `lost`), still has one.
- This replaces rev 1's "detached only + `debug_assert!`", which a panicked owner breaks (Astra D5). The tests (`q10d_08`, `q10d_09`) pin that an owner which ended normally leaves no slot.
- Order: the join `rejected` rows -> closing rows -> `segments` -> `stop` timing -> `cleanup` (`leaked`, `mark_lost`, `write_sections`).

**Rejected.**
- Right after the tx stage: it gives away the owner's last second, in which it could write its own rows.
- In `cleanup`: `stop` is UR-26's home for the joins.
- Detached-only: misses the panicked owner.

### D6 — No lease play after the claim

**Recommendation.**
- After the claim, no lease play reaches a leaf. D2a's closure answers "claimed" instead.
- The owner treats "claimed" as a halt read at that point:
  - In `running`, it settles (cause `stop`).
  - **Inside `issue()`**, it does **not** go through `issue_refused`, so no `COMMAND_REJECTED`. It settles the ports that accepted a command (cause `stop`), or goes `Idle` with the slot left as the stop wrote it if none did.
- Zero plays and STOPs stay allowed.
- What this buys: the rows the stop wrote cover every command handed over. It does not bound the RF (§0 residual).

**Rejected:** accepting one more lease after the claim. The rows would then miss a command the device was handed.

## 3. Spec text and records (implementer drafts; orchestrator lands)

- **UR-28d `**Loss:**`** (`design/18-uhd-radio.md:560`), appended in DA-1 style: "The owner keeps what these rows and the record need with its device's Replay block, as each command is admitted by the `Bundle` (a command admitted whose call has not returned counts as handed over; one refused before admission, or by the device's own loss check that the owner saw, does not) and at each confirmation, settlement and observation. A booking's `upload`, `issue` and `end` rows and its record are written once, by whoever takes that state under the block's lock first: its owner, or `Provider::stop` for an owner that did not write it (left detached, UR-16, or ended by a panic). The stop writes by this paragraph's rule (a halt received before the loss keeps its precedence), or by the shutdown's rule when the device is not lost. After the stop's write the owner writes nothing more and hands over no further lease command." *Test:* the `q10d_*` names.
- **UR-26's stop paragraph** (`:508`): add ", writes the Replay records an owner left unwritten (UR-28d) after the receive stage and before UR-30's `segments` record". UR-28d stays the one home.
- **UR-16, UR-29, UR-29a, UR-30:** unchanged; the row set does not change.
- **`## Changes` row:**
  - `| <date> | UR-28d, UR-26 | Q10 on a detached or panicked owner: closing state in the Replay block, marked at admission; the first to claim it writes the rows and the record once; no lease play after the stop's claim; the shutdown's rows without a loss. Note: an expected end is the nominal end of the last command handed over; a command accepted after the chain ran dry starts untimed and can radiate past it by its start delay (INFERRED, unchanged) Also: a play admitted by the `Bundle` and then refused by the device's own loss check counts when the stop claims first (overstates by one lease, never understates) | owner 2026-12-15, bench/2026-12-15-8c3 finding 1, this brief |`
  - `rules.py --base 6d95ad22` must pass.
- **`plan/phase8c/01-replay.md`** F1 row (`:489`): append "（送信の owner が切り離されても stop が書く．2026-12-15）".
- **KNOWN_LIMITATIONS:** none. The fix restores UR-28d's promise; the residual already exists and is not new. D3-rows-only would need a line.
- **`mech:`** `pending-provenance-collapsed` (INFERRED fit; the remedy is the ledger's recorded n110 one), updated at landing.

## 4. Operation sequences (expected outcomes)

| # | Sequence | Expected | Hardware assumption |
|---|---|---|---|
| S1 | Live repeat; cut; loss by rx; owner in `time_now` past the stages | detach row; one `end` row per port `lost`/`expected`; one record; the woken owner adds nothing to `rec` | OpTimeout chain VERIFIED (bench); no call after a loss VERIFIED (code) |
| S2 | As S1, owner inside an admitted refill `play` | `end_tick` = that play's nominal end | whether the play reached the device is unknown (INFERRED); counted (Q10) |
| S2r | A refill refused before admission (loss flag, latch) | not counted; the previous lease's end | VERIFIED (code) |
| S3 | Owner wakes during the rx stage | the owner writes (same content), the stop writes none | — |
| S4 | Stop booked, all ports confirmed, cut while waiting for the zero ACK | `observed`; per port its own UNDERFLOW, the record at the max | — |
| S5 | Loss during upload/held, owner detached; and with a user Stop queued before the loss | `radiated: false` `lost`; with the Stop `cancelled`; no record | — |
| S6 | Two ports; detached in port 1's admitted head play / port 1's head time read | issue rows once (both / port 0 only); record of exactly one lease's samples / none (partial) | — |
| S7 | Two devices; device 0's owner detached, device 1's sees the loss | each stream's rows once, from its own block | KL-49 lease INFERRED/measured |
| S8 | Wedged without a loss; also a loss published after the claim | shutdown rows (`stop`/`expected`, or `starved` with `since_last_refill_ns`); no lease play after the claim; rows unchanged by the later loss | INFERRED (no bench case) |
| S9 | Detached in `apply_values` | no rows, as the in-time loss (no slot yet) | — |
| S10 | Owner panics mid-repeat (joined) | the panic's loss; the stop closes its slot: `lost` rows and the record | — |
| S11 | Booking 1 finished; a close before booking 2 begins; then booking 2 detached in upload | the close writes nothing; booking 2's `radiated: false` rows only | — |
| S12 | D6 inside `issue()`: claim before port 1's head | no `COMMAND_REJECTED`; port 0 settled; rows as the stop wrote them | — |

## 5. Test plan

**Expected values are pinned independently of `close`.** Each assertion compares with values the test derives from the spy's admitted-call log and the manual clock: the start and `num` of each admitted lease play, giving per-port nominal ends, the stream's sample count, the cause, and the set of ports that issued. It never compares with what the slot holds, so a bug shared by the owner's and the stop's path through `close` cannot pass.

`close(core, device, k, by)` takes `by = Owner(..) | Stop { lost, halted }`. The 3a tests call it directly with an explicit `by`; the sweep that computes `lost`/`halted` comes in 3b.

Hooks:
- "Admitted" means the spy's `on_call` hook or `stop_before` gate, both inside the leaf. After 3a's seam fix that includes `time_now`.
- "Refused before admission" means a loss published in the `replay_call_checked` or `replay_play` probe.
- `fail_unreached_after` is a refusal **by the leaf after admission** (not lost, `reached: false`).
- Every test that wakes an owner after the claim reads the live `rec.replay`, `rec.bursts` and `rec.stats` afterwards, not only the copied sections.

**F = failing-first.** These close the re-check's open items. In its sub-step, the test is written and run **before** the piece it targets is coded, or with that piece's mutant applied in a `/tmp` copy, and the report quotes it failing at the assert it claims. Only then is the piece made to pass.

| Test | Sub-step | Setup | Assertion | Failure caught |
|---|---|---|---|---|
| `q10d_12_the_spy_hooks_time_now_without_logging_it` **F** | 3a | `on_call("time_now")`, `stop_before("time_now")`, and an `enter`-level check on a bare spy | the hook fires and the gate holds; the spy's log is byte-identical to before (`time_now` still unlogged); the full suite unchanged | the seam that `q10d_01/04/05/09/10` rely on |
| `q10d_01_a_detached_close_matches_an_in_time_loss_at_every_call` | 3a | `Own`, 1 port, 1 MS/s, tiled `LEN`: book -> upload -> hold -> issue -> 3 refills -> Stop -> settle -> idle. A dry run counts the leaf calls. For each call P: (a) the call answers lost with `reached: true` (`lose_after`); (b) the spy's `on_call` at P publishes the loss and runs `close(.., Stop { lost: true, halted: false })`, then the call answers lost | both arms equal the pinned expectations (rows, `end_tick`, cause, issue ports, record `samples`, `tx_bursts`/`tx_samples`); (b)'s `rec` is unchanged by the owner's later passes and `shutdown` | a transition not mirrored; in-flight dropped; duplicates; late writes |
| `q10d_01b` (same harness) | 3a | 2 ports; n = 1 (200 MS/s); sub-period waveform; late head; starved (`since_last_refill_ns`); `ReplayDramUnderflowNth` with a port unconfirmed; Stop between issue and `at`; `rp2b_m8` (`:1474`); a dry UNDERFLOW in `running` (`:1078`); `rp2b_k17` (post-Stop `TimeError`, `:1492`) | as `q10d_01` | the mirrors at `:1078`, `:1474`, `:1481`, `:1121`, `:1492` |
| `q10d_02_no_lease_after_the_claim_and_a_waking_owner_writes_nothing` **F** | 3a | no loss; the owner held at `stop_before("replay_play")` on a refill (admitted); `close(.., Stop { lost: false, .. })`; release; then **advance the manual clock past the next refill point** (the port's `accepted[len-2].end`) and pass again (variant: two ports due at once) | the held play counted (`end_tick` = its end); its `Queued` answer, `record_lease` and the next `observe` change nothing in `rec`; **no lease play reaches the leaf after the claim** (zero plays allowed); the owner settles with `cause` left as written; a loss published later changes nothing | D6 (row 11); unguarded `record_lease`/`observe`/`feed` (row 12) |
| `q10d_03_an_admitted_play_counts_and_a_refused_one_does_not` **F** | 3a | (i) `on_call("replay_play")` (admitted): loss + `close`; (ii) the `replay_call_checked` probe before a refill publishes the loss **and runs `close` there**; (iii) the `replay_play` probe likewise; (iv) a leaf refusal after admission (`fail_unreached_after`), then `close`; (v) the leaf's own loss check after the mark (`lost`, `reached: false`, `rp2b_md09`'s `LeafCheck`), owner answer first, then `close` | (i) `end_tick` = the refill's end; (ii–v) `end_tick` = the previous lease's end and the record ends there; `rp2b_md09` unchanged | known-unhanded counted (row 05: (ii)/(iii)); mark not cleared on a leaf refusal (iv) or on `lost && !reached` (v, row 22); admitted dropped (row 04) |
| `q10d_13_the_stop_s_tombstone_outlives_a_late_owner` **F** | 3a | `close(.., Stop)` while the owner is held in a call; release; the owner reaches its own end (`enter_lost` or `finish_settle`, both variants); then a `close(.., Stop)` again, a refill due, and a new booking in the list | the late owner's `close` writes nothing and the slot is still a claimed tombstone; the second `close` writes nothing; no lease play reaches the leaf; the new booking is not begun at `:546` (stays in the list) | a late owner deleting the tombstone (row 23); insert over a tombstone (row 17) |
| `q10d_04_before_issue_and_halt_precedence` | 3a / 3b | 3a: loss + `close` at a `replay_send`, a `replay_fullness`, the issue edge's `time_now`. 3b: the same through the stop's sweep, with a user Stop booked before the loss and unread | `radiated: false`, `lost` / `cancelled` (3b); no issue row, no record; the woken owner's `enter_lost` adds nothing | the cause from `is_lost()` alone (row 13); a record for an unissued booking |
| `q10d_05_a_detached_partial_issue_on_two_ports` | 3a | `close` at port 1's head `time_now`; at port 1's admitted head `play`; D6: a claim seen at port 1's admission with no loss | issue rows exactly once with the pinned port set; record absent / present with **one lease's** samples; the D6 case emits no `COMMAND_REJECTED` and settles port 0 | `obs` double-advance; partial rule; `issue_refused` on a claim |
| `q10d_06_a_detached_settlement_by_what_every_port_confirmed` | 3a | `rp2b_k14`'s rig and its twin before the UNDERFLOW; `rp2b_k19` (2 ports, one confirmed); `rp2b_m8`'s dry-edge settle | `observed` at the pinned u / `expected` for every port when one did not confirm | the `ended_at` mirrors |
| `q10d_07_two_devices_each_stream_closes_once` | 3a / 3b | `own_md`, streams on devices 0/1; stream 0 detached, stream 1 sees the loss; 3b adds the stop's sweep | each stream's rows once from its own block; the sweep adds nothing for stream 1 | wrong block; a double close |
| `q10d_08_no_slot_outside_an_active_booking` | 3a | idle owner; the `order == None` path; an unstarted refusal; a configure loss held in `apply` (`stop_before("apply")` + loss + `close`) | nothing written by `close`; the in-time rows unchanged | a slot leaked before `:546` (row 18); a detached `apply_values` writing rows |
| `q10d_09_provider_stop_closes_an_unwritten_owner` (`provider/mod.rs` tests, beside `real_owner`) **F** for (i) | 3b | a real `uhd-tx-s0` Replay owner held at `stop_before("time_now")` (admitted), the loss published, `JoinClock` advancing the tx/rx stages: (i) release after `stop` + `cleanup`; (ii) in the rx-stage `Begun` hook assert **no `end` row yet**, release, wait for the owner's end, assert its rows are there; (iii) no loss; (iv) an owner whose body panics (joined) | (i) the detach row; `instance.sections["replay"]` rows once and the record; after the owner ends, `rec.replay`/`bursts`/`stats` and the sections are unchanged. (ii) one writer, the owner. (iii) `cause: stop`. (iv) `lost` rows and the record | the stop not closing (fails on 3a's tree: the F case); closing before the rx stage; closing after `write_sections`; double writes; panicked owner missed |
| `q10d_10_no_block_lock_across_any_device_call` | 3a | the spy asserts `core.replay_block(d).try_lock().is_ok()` at entry to every leaf call, via `enter` (`apply`, `time_now` after `q10d_12`, `replay_*`), across `q10d_01`, `q10d_02` and `q10d_03` | always true | a slot section, or D2a's mark, held around a device call (UR-29a) |
| `q10d_11_a_close_between_bookings_writes_nothing` | 3a | booking 1 ends normally; `close(k, Stop)` before booking 2 begins; booking 2 detached in upload | the first close writes nothing; booking 2's rows only | a stale slot after an owner's end |

Existing tests stay green and unrenamed: the UR-28d *Test:* list, `ur_16_*`, `ur_30_*`, `rp2b_s11b`, `rp2b_md09`.

## 6. Mutation rows (`Q10D-..`; row 17 is replaced, see the end of the table)

| Row | Sub-step | Mutant | Killer |
|---|---|---|---|
| 01 | 3b | `stop` does not close open slots | `q10d_09` (i) |
| 02 | 3a | `close` ignores `claimed` | `q10d_01` (b), `q10d_13` |
| 03 | 3a | the owner's end bypasses the claim | `q10d_01`, `q10d_04` |
| 04 | 3a | `in_flight` not counted | `q10d_03` (i) |
| 05 | 3a | `in_flight` marked before admission (in the owner, before `ReplayCall`) | `q10d_03` (ii), (iii) |
| 06 | 3a | `record_lease`'s slot update dropped | `q10d_01` |
| 07 | 3a | `in_flight` counted without the ordinal check | `q10d_05` |
| 08a/b/c | 3a | the `ended_at` mirror at `:1474` / `:1481` / `:1078` dropped | `q10d_06`, `q10d_01b` |
| 09 | 3a | the `settle.late` mirror at `:1492` dropped | `q10d_01b` (`rp2b_k17`) |
| 10 | 3a | the `refilled_after` mirror dropped | `q10d_01b` (starved) |
| 11 | 3a | the D6 mark does not refuse a claimed slot | `q10d_02` |
| 12 | 3a | `record_lease`/`feed` not claim-aware | `q10d_02` |
| 13 | 3b | the halt peek dropped (cause from `is_lost()` alone) | `q10d_04` (3b) |
| 14 | 3b | the stop's cause always `lost` | `q10d_09` (iii) |
| 15 | 3a | `issuing` not set | `q10d_05` |
| 16 | 3a | `close` does not write missing issue rows | `q10d_05` |
| 17 | 3a | (replaces rev 2's equivalent "slot not removed", Opus 4c) the `:546` insert replaces a claimed tombstone | `q10d_13` |
| 18 | 3a | slot created at `:504` | `q10d_08` |
| 19 | 3a | D6 in `issue()` routed through `issue_refused` | `q10d_05` |
| 20 | 3b | `close` after `write_sections` | `q10d_09` (i) |
| 21 | 3b | detached-only sweep | `q10d_09` (iv) |
| 22 | 3a | `play_lease` keeps `in_flight` on `lost && !reached` | `q10d_03` (v) |
| 23 | 3a | a late owner's `close` deletes the claimed tombstone | `q10d_13` |

Each sub-step adds its rows and runs them with `remote_mutate.py`, together with the RP2B/UR-16/UR-30 rows on the files it touches (`tx.rs`, `block.rs`, `call.rs`, `bundle.rs`, `test_support.rs`, `mod.rs`). Moved rows are re-anchored, one match each (`rules.py`).

## 7. Hardware

**Affected hardware tests:** none change. The `hw_8c_*` Replay tests never detach an owner, and their rows come from the same `close`. They run at the next bench as the regression.

**Bench check after the fix.** Every run transmits, so the owner confirms the ≥ 30 dB attenuators first. Server from the landed commit, the 2026-12-15 wiring.
- `bench_8c3.py cut --cut drop --tx --slots A --rate R --freq 1.25e9` with the monitor, R = 1e6, 10e6 and 200e6, × 5.
- `--slots AB --rate 10e6` × 3.
- `--cut pull` × 2 if the owner is there.
- Tool change: `cut` prints `end_after_cut_s` per `end` row, projected through the termination's (`at.ticks`, `host_utc_nanos`) pair as `lost_after` is (`bench_8c3.py:266-268`). The root is VERIFIED (fact 9); the projection onto the monitor's UTC is INFERRED (host clock vs monitor timestamps).

**Gate (code PASS/FAIL).** In N of N valid runs, the `replay` section has exactly one `end` row per port, with `cause: lost`, `radiated: true` and `end_kind` `expected` (or `observed` with every port confirmed), and `bursts` has one record for the repeat.
- A run is valid when it opened and published `DEVICE_LOST`.
- KL-60 reopen failures are counted and excluded.
- The number of runs with `uhd-tx-s0` detached is recorded. If none were detached, the closing path was not exercised and the set is repeated.

**Reported per run, not gating.** RF stop − `end_after_cut_s`, for port 0 only (slot A is the monitored one), against the tolerance `max_ts_step_ms` + 20 ms for that run. An excess is a finding for the owner (§0 residual), not a code FAIL. Run end and RF stop are reported against the 2026-12-15 values; there is no fixed threshold.

## 8. Open points and findings

- **Owner:** none required while D3 (the record too) stands. The bench set and N are the owner's at the bench, as is the attenuator check.
- **Orchestrator decisions here (reversible):**
  - D2a (mark in the leaf closure of a new `Bundle` play variant; "claimed" a non-error outcome; the overcount window accepted);
  - the claimed tombstone and the refused insert over it;
  - the accepted `drain_lost` preemption race (D4);
  - D4's wedged-without-loss rows;
  - D5's sweep of every open slot;
  - D6 inside `issue()`.
- **Finding (#148, out of scope):** a detached owner's begun booking (also the halted one this step writes as `cancelled`) and its list's held bookings get no UR-26 report after a loss.
- **Events (out of scope):** events a woken owner emits after the Run's end are the Kernel's to route.
- **Refusals:** none added; EA-16 is not engaged.
- **State machine:** no new `Phase`; `claimed` lives in the slot, apart from `Phase::Lost`.

## 9. Sub-steps (Sonnet, worktree `/home/komatsu/local_work/Ez-SDRv4-bench`, branch `work/8c3`)

Each sub-step ends green (the default suite and its mutation rows) and is reviewed before the next (AGENTS §9 step 5: behaviour-changing, so Opus + Neon). The orchestrator commits each one locally after the implementer exits.

**3a — the owner side: slot, `close`, D2a, D6, tombstone, test seam.**
- Production:
  - `ReplaySpy::time_now` runs the hooks and the `enter`-level checks without adding a log line (the F test `q10d_12` first).
  - `Closing` and the trackers in `ReplayBlock`.
  - `close(.., by)` with the claim and the tombstone; every closing writer claim-aware (D1 table), including `play_lease`'s clear on `lost && !reached`.
  - The `Bundle`/`ReplayCall` play variant with the mark and `Played::Claimed`.
  - The owner's handling of "claimed" in `running` and `issue()` (D6).
  - The `:546` insert rule.
- Not yet: the stop's call.
- Tests: `q10d_12` **F**, `q10d_02` **F**, `q10d_03` **F**, `q10d_13` **F**, `q10d_01`, `01b`, `04` (3a part), `05`, `06`, `07` (3a part), `08`, `10`, `11`.
- Rows: 02–12, 15–19, 22, 23.
- The report quotes each F test failing at its claimed assert (before the piece, or with its mutant in a `/tmp` copy), then passing.

**3b — the stop: the sweep, the causes, panics.**
- Production: in `Provider::stop`, after the rx stage and before `segments`, sweep every open slot. Peek `halted()` and `is_lost()` under `streams`, release it, then `close(.., Stop { lost, halted })` under the block (D4, D5).
- Tests: `q10d_09` (i) **F** (fails on 3a's tree), (ii)–(iv); `q10d_04` (3b part, halt precedence); `q10d_07` (sweep part).
- Rows: 01, 13, 14, 20, 21.

**3c — text and the full mutation run.**
- UR-28d and UR-26 text and the `## Changes` row (§3); the `01-replay.md` F1 row.
- `rules.py --base <step start>`; `remote_mutate.py` over every `Q10D-*` row and the touched files' existing rows.
- No code change. If a row survives, the fix goes back to 3a/3b's review loop.

**Rules (every sub-step).** No hardware. No version bump. `cargo fmt --all` before reporting. Lock order `streams` -> block -> `rec`: never take `streams` while holding the block, and never make a device call (or run D2a's leaf call) while holding the block. Build output outside the tree. Tests on `/tmp`. Kill by PID. The bench check (§7) follows the landing, with the owner.

## 10. Rev 2 and rev 3 changes

| Item (orchestrator numbering) | Where |
|---|---|
| 1 admission, not refusal; admitted-call hook; refusal cases | §1.5, D2a, `q10d_03`, rows 04–05 |
| 2 per-port lease ordinal; S6 sample count | D1, D2 step 4, S6, `q10d_05`, row 07 |
| 3 every closing writer claim-aware; live `rec` checks | D1 table, D2, `q10d_02`, `q10d_09`, row 12 |
| 4 slot at `:546`; pre-`Active` direct rows; removal paths; `apply_values` | §1.4, D1 lifetime, S9, `q10d_08`, row 18 |
| 5 halt precedence; in-time order | D4, S5, `q10d_04`, row 13 |
| 6 D6 in `issue()` without `issue_refused` | D6, S12, `q10d_05`, row 19 |
| 7 joined panics; assert dropped | §1.7, D5, S10, `q10d_09` (iv), row 21 |
| 8 tests that passed with the bug; independent expectations | §5 header, `q10d_01b`, `06`, `09` (ii), `10`, `11`, rows 08–10 |
| 9 bench: root VERIFIED; `max_ts_step_ms` + 20 ms; port 0 | §1.9, §7 |
| 10 Q10 unchanged; no RF-bound claim; residual; RF reported, not gated | §0, D6, §3 Changes row, §7 |

**Rev 3 (the narrow re-check)**

| Item | Where |
|---|---|
| Opus 1: "admitted by the `Bundle`" wording; the overcount before the leaf's loss check | §1.5, D2a, §3 UR-28d text and Changes row |
| Opus 2: `Bundle::call` unchanged; mark in a new play variant's leaf closure; "claimed" not a `DeviceError` | D2a, D1 table |
| Opus 3 / Neon (c): lock order `streams` -> block -> `rec`; the stop peeks under `streams` before the block | §1.8, D1, D4, §9 rules |
| Opus 4a / Neon (d)1: `q10d_03` (ii)/(iii) run `close` in the probe; (iv) relabelled as a leaf refusal after admission | §5 hooks, `q10d_03`, row 05 |
| Opus 4b / Neon (d)2: `q10d_02` advances past the next refill point, or two due ports | `q10d_02`, row 11 |
| Opus 4c: row 17 was equivalent; replaced by the tombstone-insert row | §6 row 17, `q10d_13` |
| Neon (a): `play_lease` clears `in_flight` on `lost && !reached` | D1 table, `q10d_03` (v), row 22 |
| Neon (b): a late owner's `close` keeps the claimed tombstone | D2, `q10d_13`, row 23 |
| Neon (c): the `drain_lost`/`cancel_begun_at_loss` preemption race | D4 (accepted, label-only, no device call in the window) |
| Neon (d)3: `ReplaySpy::time_now` through the hooks, log unchanged | §1.5, `q10d_12`, `q10d_10`, §9 3a |
| failing-first tests and sub-steps | §5 **F**, §9 |
