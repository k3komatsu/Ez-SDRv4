# #158 brief — a cancelled Replay upload hands the device link on before the one-chunk hold ends (UR-28b, RM-40)

Issue: [#158](https://github.com/k3komatsu/Ez-SDRv4/issues/158), `mech:radio-rule-implemented-twice`, `area:uhd-async-reports`. Tree `work/i158` from `origin/main` (`dd9810bb`).
Test plan: [i158-test-plan.md](i158-test-plan.md). Implementer: DeepSeek V4.1 Flash (the test plan fixes what, where and which tests).

## Risk

**Risky** (AGENTS §9 step 1): it changes the Replay device link queue (`LinkQueue`, dispatch state under the `streams` lock) and the instant a booking may send, i.e. a queue and a deadline. Steps 2–3 apply.

## The rule (owner, 2026-12-11; `plan/phase8c/01-replay-decisions.md`)

RM-40: a cancelled booking counts as ended at `freed = min(its declared end, cancel + chunk_hold)` (its tombstone, `replay::cancel_upload`); "the owner of a Provider passes the link to the next upload at that instant". UR-28b **Cancelled upload**: "... at that instant, or at once when it has passed: a drain that runs on keeps its port, not the link". The next booking's floor already counts the tombstone (`start_floor` takes `link_free_at`), so holding the link to `freed` never makes it late (VERIFIED by construction: every scheduled start is at or after the end before it).

## Paths that hand the link on before `freed` today (`provider/replay/tx.rs`)

`leave_ledger` releases the queue only when there is no tombstone; with one, `land_input` releases at `freed` only while its drain loop runs, and `restart_ports` then calls `leave_queue` unconditionally ("Free at the latest after the restarts").
1. **Drain ends early** — `land_input` finds `fullness >= sent` before `freed` (the usual case: the input empties in microseconds) → restart → `leave_queue` at once. VERIFIED (probe on `dd9810bb`: B began its record 2.76 ms before `freed`).
2. **No recorded port** — the head is cancelled before its first `replay_record` (`!active.recorded[i]` for every port) → `leave_queue` at once. VERIFIED (probe).
3. **Unknown send** — a send that failed after its call (`reached`): `set_unclear`, no drain → `leave_queue` at once (one port; with two ports, the other port's drain releases at `freed` only if it is still running). VERIFIED (probe).
4. **Landed, then refused** — every port reported full but the finish time read fails or is past the deadline (`rp2b_u06b`/`u06c` shape): `held` → plain restart → `leave_queue` at once. VERIFIED (probe).
5. **Drain read fails** (not a loss) → `set_unclear` at once; and a restart refused without a loss (noted, loop goes on) → same final `leave_queue`. INFERRED from code (same exit as 1).
6. **Outside `restart_ports`** — a booking cancelled while still in the stream's list (`report_cancelled` → `leave_queue`) or refused before its upload (`refuse_unstarted` → `done`). A booking joins the link queue at admission (`Admission::register`), so a never-begun booking can be the head. VERIFIED for the list case (probe); `refuse_unstarted` INFERRED (same `Admission::done`).

## Where a wait would be wrong

- **Device lost** (UR-29): no device call after a loss; `pass()` enters `Lost` first.
- **Run stopping** (`Provider::stop`, UR-26): the shutdown has a host-time bound; a halt must be read and acted on at once.
- **Owner detached** (UR-28d, 8c-3 Q10): after the stop has passed the owner begins nothing; a wait there only delays a thread nobody joins.
- **A halt that also stops an issued repeat**: `read_list` calls `report_cancelled` for the list's bookings *before* `halt` stops the owner's issued repeat. A wait there (path 6) would delay the STOP and eat the Stop window's margin (8c-2c: 0.18 ms past `s + W` already made a port unusable). So a blocking wait cannot cover path 6.

## Fix chosen: the queue holds the link, nobody waits

`LinkQueue` (block.rs) gains `held_until: Option<i64>`. `Admission::done(device, order)` reads the booking's tombstone (`freed_at`) and passes it to `LinkQueue::done(order, freed)`: when `order` is the head and `freed` is `Some(at)`, `held_until = Some(prev.max(at))` (or `at` when none); then `order` leaves. `LinkQueue::is_head(order, now)` is `first == order && held_until.is_none_or(|at| now >= at)`; `Admission::is_head` gains `now`; `upload()` passes `self.core.now()`. Every path above already ends in `Admission::done`, so none needs its own code. Then the mid-drain release is dead and goes: `leave_ledger` always calls `done` and returns `Option<Active>`; `restart_ports(active)` and `land_input(port, sent)` lose `freed`; the final `leave_queue` in `restart_ports` goes (already done). Net deletion in `tx.rs`. Doc comments to correct with it: `leave_ledger` ("and the queue, which holds the link until the tombstone's instant (RM-40)"; returns the booking only), `land_input`'s last sentence ("the link queue, not the drain, passes the link on at `freed`"), `Admission::done` ("a head that leaves with a tombstone holds the link until its instant") and `Admission::is_head` ("may send a chunk at `now`, root ticks"). Prototyped in a /tmp copy: the five path tests pass, the existing `rp2b_s07*`, `s13*`, `m1`, `q10d*` pass, except `rp2b_s07j` (below).
- `max`, not replace: cancels are stamped in Stop order but `done` runs in owner wake-up order, so an earlier head's tombstone can follow a later one and must never shorten the hold (pinned by `rp2b_s07z_an_earlier_tombstone_never_shortens_the_hold`).
- Head only: a booking that is not the head never held the link (only the head sends), and one that left at its upload's end (`Held`, then cancelled or dropped late) is no longer in the queue, so its tombstone holds nothing (pinned by `rp2b_s07v`).

**Rejected: the issue's blocking wait in `restart_ports`** (sleep until `freed`, at most `chunk_hold`: 0.69 ms at 10 GbE, 2.76 ms at 1 GbE). (a) It cannot reach path 6 without delaying a STOP (above). (b) Clock: `freed` is root ticks of the Provider's `TimeAuthority` (`Core::now()` at the cancel: `Admission::stop`'s `now`, or `give_back_in`'s). In `owner_tests` that authority is a `ManualTimeAuthority` moved only by `Own::sync()` (inside `advance_ns`), while the device's time (`ReplayCall::now` → `Bundle::time_now_of`) follows the manual `HostClock` that the owner's own `host.sleep` advances. A loop on `core.now()` inside one pass would never see time move (it hangs or runs to a cap); a loop on the device time works, as `land_input`'s drain does, but compares two clock sources for one rule (the twice-implemented mechanism again) and adds a device read that can fail. (c) Stop and loss latency grow by up to 2.76 ms and need explicit `is_lost`/`ended` exits. (d) It keeps two release points (mid-drain and after the restarts).
**Rejected: an owner-side pending release** (`pending: Option<(order, at)>` checked each turn): new state that every exit (loss, shutdown, panic, detach) must clear; a missed exit blocks every other stream of the device's link. The queue-side hold is an instant, not a state, and is inert once passed.

Clock of the new check: `held_until` and `now` are both `Core::now()` root ticks, the tombstone's own clock. In `owner_tests` B's owner reads it at each pass, after the test's `advance_ns` → `sync()`; nothing sleeps on it, so the manual clock cannot hang. B's first pass at the head then comes within one 200 µs idle wait of `freed` (production) or one test step.

## Operation sequences (A on stream 0, B on stream 1, same device; B begun and behind A)

| # | Sequence | Expected after the fix | Today |
|---|---|---|---|
| S1 | A sends a chunk; Stop A; A's drain ends at once | A's owner returns before `freed` (no wait); B's first `replay_record` at the first instant ≥ `freed` | B at once (VERIFIED fail) |
| S2 | A begun, no record; Stop A | same as S1 | B at once (VERIFIED) |
| S3 | A's send fails after its call | port unusable (UR-39); B's first record ≥ `freed` | B at once (VERIFIED) |
| S4 | A landed, finish time read fails | A refused, port usable; B ≥ `freed` | B at once (VERIFIED) |
| S5 | A in the list, never begun; Stop A | B ≥ `freed` | B at once (VERIFIED) |
| S6 | `freed` already passed (pruned tombstone or Stop past the issue edge: `rp2b_s07m`) | no hold, B at once | same (unchanged) |
| S7 | A `Held` (left the queue at its upload's end), B sending; Stop A | B's next chunk at once (A held nothing) | same |
| S8 | device lost during the hold | B's owner enters `Lost` in its next pass, no device-time wait, no record | same |
| S9 | `Provider::stop` (or a user Stop on B) during the hold | B's shutdown or cancel is not delayed by the hold | same |
| S10 | drain longer than the hold (`rp2b_s07l`) | B head at `freed` while A's drain goes on | same (now by the queue, not the drain loop) |

All Fake (`FakeDevice`, manual clock). Hardware assumption: a STOP/restart does not clear what is on the block's input (VERIFIED from `axis_replay.v`, the 12-11 decision); the one-chunk bound on the transport is INFERRED (unchanged).

## Refusals, state machine, spec, KL, hardware

- **Refusals:** none new, none changed (EA-16 untouched).
- **State-machine discipline:** no new owner phase or field; the owner's states are unchanged. The queue gains one instant (`held_until`), not a composite state. The rule stays one: `Admission::done` reads the shared rule's tombstone (`ezsdr_radio::replay::cancel_upload`), which MockRadio also uses for its floors (RM-40).
- **Spec (`design/18-uhd-radio.md`, DA-1):** UR-28b **Cancelled upload**, the hold as its own sentences after "at once when it has passed": the owner passes the link at that instant "whatever path the booking left the link queue by (a drain that ended early, no record begun, a send that may have reached the device, a landed upload refused after fullness, a booking cancelled or refused before its upload)"; only the head holds, one that left at its upload's end holds nothing, and a drain that runs on keeps its port, not the link. UR-28b `*Test:*` line: add `rp2b_s07q` … `rp2b_s07z`. One `## Changes` row: `| 2026-12-16 | UR-28b | #158: a cancelled head holds the device link until its tombstone's instant on every path (the link queue holds it, taking the max of the head's tombstones so an earlier one never shortens the hold; no thread waits, which would delay a STOP and mix clock sources) | [#158](https://github.com/k3komatsu/Ez-SDRv4/issues/158) |`. RM-40: no edit (it already says it). `rules.py --base dd9810bb` must pass.
- **KNOWN_LIMITATIONS.md:** no impact (no user-visible ceiling; a following upload starts at most 2.76 ms later, still within its declared floor; KL-58 unchanged).
- **Hardware tests:** none checks the link hand-over between two streams after a cancel (`hw_8c2b_*` book after a Stop at the floor, which already counts the tombstone). 8c-3's `RECLAIM_WAIT` is the 500 ms reclaim at reopen, unrelated; the bench does not measure this hold. No bench run needed (INFERRED).

## Third-strike rule

`mech:radio-rule-implemented-twice` stands at 19 issues: its third strike passed long ago and was answered by design notes 36, 38 and 40 (one rule, decided once, pinned by tests). #158 is two release paths inside one Provider for one RM-40 instant; the fix applies that answer (one release point, `Admission::done`, on the tombstone's own clock). No new design note. Ledger: add #158 to the row (20) with one line.

## Owner

Nothing to decide: no API, refusal text, default or KL change. The fix differs from the issue's proposal (no blocking wait); the orchestrator records that choice (reversible).
