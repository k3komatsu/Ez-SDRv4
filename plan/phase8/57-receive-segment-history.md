# 57 — #145: receive-segment history (a line holds only outstanding work)

Accepted (owner, 2026-12-13) and implemented as #145 ([dispositions](reviews/i145-dispositions.md)). This is the step-0 design (Revision 1). As built, read these over it where they differ: RM-43 names **three** zero-sample cases kept out of parity — an abort after the origin before the first sample, a `Provider::stop` at exactly the origin, and the Run's first receive segment cut before T0 (owner O3, O6); MockRadio keeps no stored `Rx.cut` (an `ended` guard settles each segment once) and writes a restart's snapshot into the first kept row of its origin (`origin_row`, rows unchanged from before #145; MR-27 states no rule for it, O8); the UHD Module decides an abort's floor when the abort End is booked (`last_started`: a segment uhd-rx never started is floored at sample 0), so a never-started restart has no row on every path; a Run refused at Validate or Plan writes `segments: []`. A later issue aligns the two Providers on "a segment that delivered no sample has no row" (O7). Paths to review files named below are in the step's record directory outside the repository.


Drafted 2026-12-12 by an Opus subagent, read-only, on `main` 81505773, from `brief.md` in this directory. Revised 2026-12-13 after the design reviews of Fable 5.2 (SOUND WITH CHANGES), GPT-6.3 Astra (UNSOUND as written) and Gemini 4 Neon (SOUND WITH CHANGES) and the owner's O1 and O2 (`owner-decisions.md`); every finding's disposition is in the table at the end. VERIFIED = read at the cited `path:line` on that commit; INFERRED = reasoning not checked by running anything. Nothing was built or run. Paths are relative to the repository; `lib.rs` is `crates/ezsdr-mock-radio/src/lib.rs`, `timeline.rs` is `crates/ezsdr-radio/src/timeline.rs`, and `core.rs`, `core/records.rs`, `rx.rs`, `control.rs`, `mod.rs`, `tx.rs` are under `crates/ezsdr-radio-uhd/src/provider/`.

## 0. Recommendation

Hand the frozen prefix out of the line, prune on each Provider's own clock instead of at a segment's edge, and record UHD's segments where RM-42 already bounds rows. This is the upgrade note 23 declined until a Run's segment count made it measurable (`plan/maintenance/23-one-line-per-stream.md:146`, (b)).

1. **`timeline`, one rule for both Providers.** `Line::prune(before) -> Vec<Segment>` folds the items that take effect before `before`, hands back the segments they ended and drains them from `Line.plan` in the same call. Invariant after every prune, consecutive prunes included: *returned ++ plan after == plan before*. A line then holds only outstanding work: the running segment, what is booked ahead, and the items that can still change them.
2. **Each Provider prunes on its own clock, never waiting for a segment to begin or end.**
   - MockRadio: at the end of every step, after its receive streams are settled, every receive line is pruned before the step's instant `u`. A receive segment keeps its settled cut in its own state, so nothing reads an ended segment from its line.
   - UHD: uhd-rx, holding no segment, prunes its stream's line each time it reads the plan for the next segment, before the earlier of `now` and the instant of that segment's command; idle, that is every 1 ms. Nothing is pruned once the Run has ended.
   - Cancelled, refused and redundant commands, on unlinked and channel-less lines too, then leave the line within one step (Mock) or about 1 ms of an idle owner (UHD).
3. **Configurations follow the plan.** A start's snapshot (Mock) or configuration (UHD) is inserted only when its booking succeeds, in the same critical section, and kept while a segment of the plan names that start.
4. **UHD records segments as bounded rows (O1, O2).** `timing`'s `plan` row becomes the section `ezsdr.radio.uhd.segments`: a new RM-43 row (the fields both Providers share, in MockRadio's names and shapes) plus `ticks_per_sample`, kinds `rx:s<k>` / `tx:s<k>`, the first N per stream and the rest counted in `record_bound`. A row is pushed when a prune hands its segment back; the segments still on the lines are pushed once by `Provider::stop` after it has joined the receive owners, so a refusal during the stop is in the record.
5. **UHD stops booking transmit `Stop`s on their line.** The planner ignores them (`timeline.rs:453`), MockRadio never books them (`lib.rs:1940`), and transmit lines are never pruned, so a Reactor that stops a transmit stream per burst grows the line and makes each booking linear in the Run.
6. **`PendingReport.joined` stays separate** (§4.6): a new issue labelled `mech:per-run-list-unbounded`. So does the Kernel's clock registry scan (§1, last row).

Owner decisions (what the Manifest records, AGENTS §9):
- **O1** — settled 2026-12-13 as recommended: the `plan` row is replaced by the bounded `segments` section.
- **O2** — settled 2026-12-13, revised after Fable M1: the fields both Providers' rows share take MockRadio's names and shapes (`origin` and `ended_at` as TimePoints); UHD adds `ticks_per_sample`; Mock-only fields stay Mock's. This draft states the shared fields once, as RM-43.
- **O3 (new)** — a receive segment that a loss or an abort cuts at its origin after that origin, before its first sample: MockRadio keeps the row it wrote when the segment began (`ended_at` = its origin, `lib.rs:1609-1622`, MR-25); the UHD Module has none, as its `plan` row has none today (the plan drops a segment cut with no sample, `timeline.rs:486-490`). Recommended: keep the difference, state it in RM-43, keep parity cases away from it. Aligning is alternative H (§3).

Everything else is the orchestrator's: the prune points, the record instant, the transmit Stop, the guard, PendingReport and the clock scan as their own issues, staging, risk, tests and mutation rows. Note 55 §12's earlier choice (`plan/phase8/55-provider-memory-bounds.md:258`: "`Line::prune` keeps the first N folded segments and counts the rest") was the orchestrator's; this draft replaces it (alternative A).

## 1. What grows today (VERIFIED unless marked)

| What | Where | Growth | Cost |
|---|---|---|---|
| MockRadio receive line items | `book_rx` at a Stop, a `start_rx` and the end (`lib.rs:1947,1972,1538`); the only `prune_stream` caller in the tree is UHD's (`core.rs:703`) | 2 per restart, 1 per Stop of a stopped stream | `rx_settle` replays every item every step (`lib.rs:1608` → `timeline.rs:235-238`) |
| UHD receive items the trigger never reaches | `finish_locked` prunes only when the ended segment is still in the plan with a `by` (`rx.rs:401-402`, `core.rs:702`): never for a restart cancelled before its origin (cut with no sample, `timeline.rs:486-490`), a refused one (`rx.rs:530-543`), Stops of a stopped stream, or a channel-less line | 2 per cancelled or refused restart, 1 per redundant Stop | every booking and `streaming` replays them, under the streams lock uhd-tx takes every turn |
| Past segments in `Line.plan` / `start.out` | `cut` pushes into `start.out` (`timeline.rs:489`), kept by design ("Their plan, the segments of the pruned items included", `:175`) | 1 per segment, both Providers | `replan` clones them on every booking, `made` and `streaming` (`:246,252`); `Line::segment` scans them (`:229-231`), which UHD calls per block (`rx.rs:401,409,876`) |
| UHD `plan` row | `Streams::record` (`core.rs:796-816`), written once at `Provider::stop` (`mod.rs:942-948`) | every segment of every stream, in one row | RM-42 counts it as one row of kind `plan` (`design/18-uhd-radio.md:593`) |
| MockRadio `rx[k].snapshots` | inserted after a successful booking (`lib.rs:1972-1975`), never removed | 1 per start | — |
| UHD `configs` | inserted before the booking (`control.rs:556-557`), so also when it fails (`core.rs:636-639`) or the stream is unlinked and has no line (`control.rs:353-356`, `core.rs:631`); dropped only by a prune (`core.rs:705`) | 1 per start | — |
| UHD transmit line items | every transmit Stop booked (`control.rs:496-497`); transmit lines are never pruned | 1 per transmit Stop | each booking replays them all (`timeline.rs:192-203`) |
| UHD `PendingReport.joined` | `tx.rs:428-434`, emptied when the device burst's report retires it (`:437-475`) | 1 per Kernel burst that joins an open device burst | a late report names them all (`:463`, one `TIME_ERROR` each at `:1569-1571`) |
| Kernel clock records (KL-7 *Also*) | one per receive segment; `ClockRegistry::end` scans all of them at each segment's end (`crates/ezsdr-kernel/src/time/domain.rs:403-417`) | 1 per receive segment | each end linear in the Run; out of scope, filed separately |

v1 wrongly put redundant Stops in note 55 §12's client-paced class: a native component can push a targeted Stop every turn (`crates/ezsdr-exec-native/src/lib.rs:69-80`), and an unpruned item makes every later booking slower, which class C (constant-cost entries) does not cover.

## 2. User-facing contract

| | Today | After |
|---|---|---|
| UHD Manifest | `timing` holds one `plan` row: every segment of every stream (stream, sequence, origin, end, channels, ticks per sample, integer root ticks) | no `plan` row; `segments`, always written (`[]` when empty), one row per segment: RM-43's `direction` (`"rx"` / `"tx"`), `stream`, `sequence`, `origin` and `ended_at` (TimePoints in the root), `channels`, plus `ticks_per_sample` (`[num, den]`); a stream's rows in origin order; the first N of each kind `rx:s<k>` / `tx:s<k>`, and `record_bound.omitted.segments.<kind>` counts the rest exactly (RM-42) |
| Refused segments (UHD) | no plan entry, except one uhd-rx refuses after the record was taken (Astra M3) | no row, a refusal while `Provider::stop` joins the receive owners included; only a receive owner left detached by UR-16's join bound can refuse after the record, and that row stands |
| `sequence` values (UHD) | each transmit `Stop` spent one | none does, so later values are smaller: an order, as `parity.rs:13` compares them, never a count |
| MockRadio Manifest | `segments` rows (MR-27), bounded since note 55 step A | unchanged rows; RM-43 states their shared fields |
| Mock against UHD | two shapes (`plan` row against `segments`) | one shape for the shared fields; O3's case differs |
| Kernel `clocks` | one record per receive segment, unbounded (KL-7 *Also*, `KNOWN_LIMITATIONS.md:105`) | unchanged; past N the only per-segment trace (origin, end, rate) |
| Python | `RecordBoundWarning` reads `record_bound.omitted` generically (EA-16, `design/16-easy-api.md:175`); nothing reads `plan` | unchanged: a restart loop past N warns, naming `segments` and `record_rows_per_kind` |
| Behaviour | — | none beyond the rows above: every thread reads the plan it reads today (fold invariant), MockRadio's stored cut is the plan's (§4.2), configurations are read only for segments the plan holds (§4.5), and a transmit Stop is applied in the same cases (§4.4) |

A user can read each stream's first N segments with their channels and command, and the exact number left out: kept rows plus `omitted` is the stream's segment count (UHD's `stats.rx_segments` counts uhd-rx's restarts, `rx.rs:525`, not a stream's first segment). Past N, a segment's channels are nowhere in the Manifest; `record_rows_per_kind` (up to 100 000) raises N.

Readers of the `plan` row (`grep -rn '"plan"\|what.*plan\|\.plan\b' crates/*/tests python bench plan`): `crates/ezsdr-acceptance/tests/parity.rs:898`, `crates/ezsdr-radio-uhd/tests/fake.rs` (`plan_row`, `plan_stream`), the unit tests in `mod.rs` (`assert_one_plan_row`, `:2062`; `ur_26_the_stages_enqueue_and_decide_in_order`, `:2749`) and `core/records.rs:246`. No hardware test, Python module, bench tool or server test reads it (`crates/ezsdr-server/tests/protocol.rs:1934,1992` read other `timing` rows).

## 3. Alternatives rejected

| Alternative | Why rejected |
|---|---|
| **A. The issue's and note 55 §12's: the line keeps the first N folded segments and counts the rest** | A second first-N bound inside the planner beside RM-42's, with a count outside `record_bound` that EA-16's warning would need a special case to see. Kept in `start.out`, every `replan` clones up to 100 000 segments (about 6–8 MB per booking and per Mock step, INFERRED from the field sizes). MockRadio never reads it (its rows are written at begin). |
| **B. Drop the history: the `plan` row shows only the live plan at the stop** | Loses each segment's channels and command (design 33 D3's 6, `plan/phase8/33-channels-and-streams.md:94`) for all but the last few segments, even in short Runs; `vh_8_the_same_manifest_plan_rows` and `_sequence` (`parity.rs:2303,2327`) fail with two restarts. |
| **C. Per-segment `timing` rows (`what: "plan"`)** | `timing` is the instant log with one kind per `what` (`core/records.rs:20-21`); it would need a special kind rule, and a reader would combine UHD `timing` rows with MockRadio `segments` rows. |
| **D. Keep every handed-back segment in an unbounded UHD list** | Fixes the per-booking time only. v1 used it as a transitional form; dropped (Fable m6). |
| **E. v1's triggers: prune at a receive segment's tune (Mock) or end (UHD), before the command that began it** | Commands that never make a segment never reach either: cancelled restarts, refused ones, Stops of a stopped stream, channel-less lines (Astra M1, Neon M3, Fable m1, m2). |
| **F. v1's record: `Option<Bounded>` taken at a record before the transmit stage** | Taken before uhd-rx's last refusal, so a refused segment keeps its row (Astra M3), and it moves a list across threads. Replaced by one rule (§4.3): no prune once the Run has ended, and the record after the receive join. Fable M2's guard alone still records a segment refused during the stop; the move alone lets a detached uhd-rx prune after the record and fold the end items `undeliver` reads (`core.rs:593`). |
| **G. Fable m1: book no receive Stop on a line that is not streaming** | Unneeded: the general prune folds an inert receive Stop within a step or 1 ms, and booking it keeps the planner's input as received. Transmit lines are never pruned (six readers take `plan.first()` as the clock's segment, Fable F6), so item 5 stays. |
| **H. O3 aligned: UHD writes a row for a begun segment the plan dropped** | A third write point, in uhd-rx after the end, that must tell an abort after the origin (Mock: a row) from a cancel before it (Mock: none) without the plan; and MockRadio's own abort floor is suspect there (§12). |
| **I. MockRadio clears `running` once its tail is delivered, instead of storing the cut** | Changes the `delivered` floor `stop_at` books under `abort` (`lib.rs:1536-1540`), a behaviour change; the stored cut changes nothing observable. |

## 4. Design

### 4.1 timeline
- `pub fn prune(&mut self, before: i64) -> Vec<Segment>`: replay the sorted items with `e < before` into `start`; `items.retain(|item| item.e >= before)` (the same set as today's sorted split, without the `keep.contains` scan, `timeline.rs:220-224`); `let handed = std::mem::take(&mut self.start.out)`; `debug_assert!(self.plan.starts_with(&handed))`; `self.plan.drain(..handed.len())`; return `handed`. `Lines::prune_stream` returns it. With nothing before `before` it sorts the line's few items and returns `[]`.
- The invariant holds by construction (VERIFIED by reading): `out` grows only in `cut` (`timeline.rs:489`); the folded items are a prefix of the replay order, so their cuts are a prefix of the plan; `start.out` is empty between calls, so `replan` clones only the checkpoint. A refused-running mark folds as today (P1063).
- A segment whose start folds stays in the plan with its `by` while it runs: it is `State.running` (`timeline.rs:399-400`), which `finish` appends (`:460-468`). The previous cut, which the next start's origin depends on, folds into `State.previous` (`:401-402`).
- Docs: `Line.plan` becomes "the segments the kept items make, the running one included; `prune` hands back the others"; `prune` adds to the caller's guarantee "and nothing asks for a segment it hands back or for `made` at an instant before `before`".
- One helper, `Line::names(seq) -> bool` (a segment of the plan has `by == Some(seq)`), so both Providers keep configurations by one rule (§4.5).

### 4.2 MockRadio
- **Trigger.** At the end of `advance(u)`, inside `if self.started`, after the loop that calls `rx_settle(k, u)` (`lib.rs:2617-2620`), every receive line is pruned before `u`; the handed-back segments are dropped (their rows were written at begin, MR-27). Then `snapshots.retain` (§4.5).
- **Settled cut.** `Rx.ended: bool` (`lib.rs:210`) becomes `Rx.cut: Option<i64>`, set where `ended` is set (`:1637`). `rx_cut` (`:1575-1578`) returns it when set, else the plan's; `rx_settle` (`:1605`) returns at once when it is set; `rx_finish` (`:1661`) and the read floor (`:2649`) read it as they read `ended`. Equivalent today (INFERRED): a settled cut never changes, since no item with `e < u` is booked after step `u` and MockRadio refuses no booked item (`lib.rs:746` is its only `.refuse(`), so `made` keeps returning the same cut and `rx_settle`'s `None` arm is unreachable for a settled segment. After the change it is what keeps that arm from firing for a handed-back segment (Fable F1: a second `rx_stops_applied`, a second clock end) and `rx_cut` from returning 0 for a tail still being delivered.
- **Why `u` is safe** (RM-25's precondition; VERIFIED by reading unless marked):
  - No later booking takes effect before `u`. A later step's Actions are booked before its `advance` (`lib.rs:3104-3110`) at `e ≥` its `u' ≥ u` (`command_instant`, `timeline.rs:261`); a loss is booked at its fault's tick, which fires in a later `advance` at `f > u`. INFERRED: a step's `u` never decreases.
  - No refusal reaches a pruned item: MockRadio refuses none.
  - Nothing asks `made` before `u`: `rx_runs` asks at a fault's tick, fired in a later step (`:880`); `rx_settle` at `u` or `until`; `rx_begin` at a later origin; `stop_at` at its `now`.
  - Nothing asks for a handed-back segment. One is handed back only when the item that cut it has `e < u`, so its origin is at or before `u`: it has begun (linked), been tuned (`tune_next` goes in origin order, `:1270-1274`; every candidate at or before `u` runs in `advance(u)`, `:2556-2561`) and lies before `from` (`rx_next_segment`, `:1681`). A segment cut before its origin is in no plan. An unsettled running segment has no cutting item at or before `u` (`rx_settle(k, u)` just saw none), so it stays; a settled one is read from `Rx.cut`.
  - Search: `grep -n "lines\.\|\.made(\|\.segment(\|\.plan\b\|snapshots\|\.streaming()" lib.rs`; transmit lines are not pruned.
- **Kept-row index (Neon).** `tune` (`:1295-1299`) and `end_layout_segment` (`:1375-1386`) scan the `segments` section for their row: up to N × streams rows per segment, all of them for a segment past N. `record_layout_segment` keeps the row's index, when `push_row`'s slot kept it (`:1070-1080`), in the segment's own state, `Rx` or `TxClock` (`:342`), and both index it after checking the segment's key. The start's rollback truncates rows and clears `running` together (`:3012-3024`).

### 4.3 UHD
- **Trigger.** In `Rx::begin` (`rx.rs:438-449`), in the section that holds the streams lock, after the holder check and the read of `next`: `streams.prune(&core, key, before)` with `before = min(now, e(next.by))` when `next` has a `by`, `now` when no segment is next, and no prune when the next segment has no `by` (the Run's first, not begun). `finish_locked`'s prune (`rx.rs:401-402`) is deleted; `Streams::prune` takes the boundary, not a `by`.
- **Why it is safe** (VERIFIED by reading unless marked):
  - Later bookings: uhd-control books at `now` read under the streams lock (`start_rx`, `control.rs:544-557`; receive Stop, `:516-523`), `Provider::stop` books its end likewise (`mod.rs:934-940`), a loss reads `at = now()` under it (`core.rs:1218-1220`), and `now` never decreases (`crates/ezsdr-radio-uhd/src/authority.rs:146`).
  - Refusals: uhd-rx refuses only `next.segment.by` (`rx.rs:534`), a segment it reads in this section or a later one; `before ≤ e(next.by)`, and every later start takes effect at or after it, so a refusal always finds its item (`Line::refuse`, `timeline.rs:207`; `planned().refused`, `core.rs:718`).
  - Readers: `begin` runs only when uhd-rx holds no segment (`rx.rs:243-256`), so its floor is clear (`finished`, `core.rs:600-601`) and no end booking asks `made` for a held segment (`core.rs:631-634`). `owner_configure` re-reads `next.segment` (`core.rs:1756`), which stays planned: an item that cuts it takes effect after its start. A handed-back segment lies before `from`. `undeliver` reads end items (`core.rs:593`), which exist only once the Run has ended.
  - Another holder makes `begin` return before reading the plan (`rx.rs:442-446`), so nothing is pruned then.
  - Bounds: an idle uhd-rx runs `begin` every 1 ms (`rx.rs:229-236`). While it holds a segment the line can take only the Stop that ends it and what arrives during that segment's tail: a time, not a count.
- **No prune once the Run has ended** (Fable M2). `Streams::prune` returns at once when `self.ended` (`core.rs:288`, set first in `end`, `:675`). End items then stay for `undeliver`, and a detached uhd-rx cannot push after the record. Nothing grows meanwhile: uhd-control returns once `stop` is set (`control.rs:393`) and books nothing after a loss (`:398`); Stops re-check the loss under the lock (`:477,519`). Fable's unchecked premise, checked: `start_rx` has no such re-check (`:534-558`), so one `start_rx` that passed the loop's check before the loss was published can still be booked: one item, not a growth.
- **Rows.** `Records` gains `segments: Bounded` beside the seven (`core/records.rs:70-81`); `written()` writes it always (`[]` when empty, as `applied` is and as MockRadio's is, `lib.rs:527`) and its omissions in `record_bound` from the same borrow (`:142-171`). `Streams::prune` pushes one row per handed-back segment, kind `RowKey::stream(Some("rx"), k)` (`crates/ezsdr-radio/src/records.rs:34`): RM-43's fields plus `ticks_per_sample`, the TimePoints from `core.at(tick)` (as `rx.rs:396`). Lock order streams → records exists (`control.rs:504` through `core.timing`, `core.rs:1132-1137`); INFERRED: no path takes them the other way (`grep -n "lock(&core.rec)\|lock(&self.core.rec)"` finds only short pushes and `written()`).
- **The record.** `Streams::record` (`core.rs:796-816`) pushes every line's plan as rows (receive then transmit, by stream, in plan order) instead of returning the `plan` row. `Provider::stop` calls it once, after the receive stage join (`mod.rs:966`), when uhd-control was started (the `control_ran` condition of `:942-948`, moved). A stream's rows are in origin order: each prune hands back a prefix of the plan, and a segment left on the line began after every segment handed back before it (INFERRED from the prefix property).
- **Exactly once.** A segment is either handed back by a prune before the end (pushed then) or on its line at the record (pushed there): the drain removes what a prune hands back, nothing is pruned after the end, and `stop` runs once (`mod.rs:923-925`). The exception is UR-16's detached receive owner (§2).
- **Leftovers (Fable m8).** `rx_segment` stays: it holds the instant uhd-rx began a restart (`at`, `rx.rs:525`), which the row does not. `"plan"` leaves the kind list of `key_timing_by_what_and_the_five_counted_names` (`core/records.rs:246`).

### 4.4 Transmit Stop
- Delete the booking (`control.rs:496-497`) and its `booked` gate (`:499-502`): `booked` is always true for a transmit Stop today, since every transmit stream has a line (`control.rs:363-384`) and an inert item cannot fail a replan that succeeded without it (`timeline.rs:192-203,453`). So `stop_at` runs in the same cases.
- What changes: no `seq` is spent (§2), and `changed` is not re-run after a Stop; that re-run only retried a clock end that had already failed (INFERRED edge). A transmit line then takes only its end: `changed`'s comment ("booked only with Stop and end", `core.rs:784-786`) follows.
- Tests: `control.rs:1085,1893` assert the booking and change with it; mutation row P503 goes; `i148_d2_…records_nothing` (`replay/owner_tests.rs:4795`) checks that a Stop after a loss adds no line item, which for transmit lines can no longer fail: its item count narrows to the receive line (Neon).

### 4.5 Configurations and snapshots
- UHD inserts the configuration only when `streams.book(…)` returns true, in the same section (`control.rs:556-557`; Astra M4, Neon M2). `book` and `changed` read no configuration (`core.rs:629-644,783-795`). An unlinked stream (no line) and a booking whose instant overflows insert none. MockRadio already inserts after a successful booking (`lib.rs:1972-1975`).
- After each prune both Providers keep a start's configuration while `Line::names(seq)`: UHD's `configs.retain` (`core.rs:705`) and MockRadio's `snapshots.retain`. Readers: UHD's `planned()` for each segment of the plan (`core.rs:717`), used for the next one (`rx.rs:447`, `core.rs:1756`); MockRadio's `tune` and `rx_values` at a segment's origin (`lib.rs:1302,1362`). Keeping by kept item (UHD's rule today) would drop, in MockRadio, the snapshot of a booked-ahead segment whose start folded at a step's end, and its row would state the Run's configuration (`lib.rs:1362`).

### 4.6 `PendingReport.joined`: a separate issue
A different structure under a different rule: UR-28's correlation of device reports to Kernel bursts, not a timeline line. Bounding it means deciding which joined bursts a mid-chain `Underflow` or `TimeError` names; today each joined target gets its own event (`tx.rs:463,1569-1571`), a user-visible fan-out. INFERRED, UHD source not read: a late report comes only at a device burst's start, an underflow anywhere. Same mechanism label; its own design.

## 5. Corner cases (principles)
1. **A line holds outstanding work, not history.** Outstanding: the running segment, what is booked ahead, and the items that can still change them (a start uhd-rx may refuse, a Stop or start not yet past). An ended segment leaves at the next prune; a command that made no segment folds there too.
2. **The boundary.** RM-25 states the precondition once (no later booking before it, no later refusal of a pruned item, no reader of a handed-back segment or of `made` before it); MR-25 and UR-17 state each Provider's boundary.
3. **Late reports and fault lookups.** UHD's reports belong to the segment uhd-rx holds, never pruned while held; a refusal reaches only the next start. MockRadio's faults fire in tick order before the step's prune. A future reader of an older segment must move the boundary; it must not read the record.
4. **Loops.** Restarts, cancelled restarts, refused restarts, Stops of a stopped stream, starts and Stops on channel-less lines: each leaves at most the items of one step (Mock) or of one held segment's tail plus 1 ms (UHD).
5. **A stream that never stops.** One segment, no items; its row is written at begin (Mock) or at the stop (UHD).
6. **Loss and `Provider::stop`.** The end is booked once on every line (`core.rs:668`); the lines are frozen from then; the record after the receive join holds what they then hold.
7. **A refused start (UHD).** No plan entry and no row, whether refused before the end or while the stop joins the receive owners; refused by a detached owner after the record, its row stands.
8. **A prune at an item's own instant** keeps that item (J56), as now.
9. **A Run that never reaches `Provider::stop` (UHD)** has the hand-back rows only; today it has no `plan` row.
10. **O3's case:** a segment a loss or an abort cuts at its origin after that origin, before its first sample, has a Mock row and no UHD row.

## 6. Check against the promises

| Text | Effect |
|---|---|
| RM-25, `design/07-radio-model.md:290`: "pruning leaves the line's plan unchanged" | becomes: "…only when no later booking can take effect before it, no later refusal can reach a pruned item, and nothing asks for a segment it hands back or for the plan as of an instant before it. It folds pruned items into its starting state and hands back the segments they ended; those, followed by the plan after pruning, are the plan before it. MR-25 and UR-17 state each Provider's boundary." The tests named there stay |
| **RM-43** (new) | the `segments` row both Providers write: always written, one row per segment, kind `rx:s<k>` / `tx:s<k>` under RM-42; `direction`, `stream`, `sequence` (an order; `null` for a segment no command began), `origin` and `ended_at` (TimePoints in the root, `ended_at` the first instant after the segment, `null` while no cut is planned), `channels` in block order; a stream's rows in origin order; a Provider spec states when its rows are written and adds fields; O3's difference stated |
| RM-42 (`:426-428`) | unchanged; `segments` uses the per-stream kind it allows (`<name>:s<k>`) |
| MR-25, `design/09-mock-radio.md:182` | adds the boundary (each step's instant, after the step's streams settle), the stored cut, and the snapshot rule |
| MR-27 (`:192`) | cites RM-43 for the shared fields; keeps `phase_behavior`, `coherence`, `values` and the row at begin |
| MR-33 (`:219`), MR-34 (`:223-227`) | unchanged (a snapshot is read at its own segment's origin) |
| UR-17, `design/18-uhd-radio.md:371`: "When a segment ends, the timeline's items before the command that began it are pruned." | becomes: "Holding no segment, uhd-rx prunes its stream's line each time it reads the plan for the next segment, before the earlier of now and the instant of the command that begins it, and records the segments handed back (UR-30); nothing is pruned once the Run has ended." The §6 row `ur_17_an_ended_segment_prunes_the_items_before_it` (`:948`) is replaced by the idle prune's test |
| UR-25 (`:469-470`): "uhd-control the `Stop`s and `start_rx`s" | "a receive `Stop` and a `start_rx`; a transmit `Stop`, which changes no plan, is applied to the stream's bookings without being booked" |
| UR-26: "UR-30's plan record … is written after the uhd-control stage and before the first transmit `Shutdown`" | "UR-30's record of the segments still on the lines … is written after the receive stage" |
| UR-30 (`:590,593,596`) | `timing` loses `plan`; a `segments` section (RM-43 plus `ticks_per_sample`), a row when a prune hands its segment back and the rest at the stop, the detached-owner exception; the bound's list adds `segments` and its kinds; `stats.rx_segments` named as restarts only; `ur_30_the_plan_names_every_stream_at_the_stop` (`fake.rs:9696`) and `ur_16_…does_not_write_a_second_plan_row` (`mod.rs:2329`) renamed to rows |
| EA-16 (`design/16-easy-api.md:175`) | unchanged (generic) |
| KL-46 (`KNOWN_LIMITATIONS.md:240-245`) | UHD's section list adds `segments`; *When* adds "more than N segments of one stream"; the workaround notes that UHD's `rx_segments` counts restarts |
| KL-7 *Also* (`:105`) | unchanged and still true; the per-end scan goes to its own issue |
| KL-57 (`:456-485`) | untouched |
| Design 33 D3's 6 | kept for each stream's first N segments, as MockRadio's rows already are |

## 7. Hardware evidence
None is needed (VERIFIED by reading, not on a bench). The change is host bookkeeping: no device call changes, every thread reads the plan it reads today (fold invariant), the prune moves inside uhd-rx's idle turn with no device call, the record moves after the joins, and the transmit Stop is applied in exactly the cases it is today. No `#[ignore]` hardware test reads the `plan` row or computes an expectation from the prune rule (`grep -n '"plan"' crates/ezsdr-radio-uhd/tests/hardware.rs` finds none), so no rehearsal is owed.

## 8. What the choice makes impossible later
- No Provider can re-read a pruned segment from its line, and `Line.plan` is no longer a stream's history: a later feature that needs an older segment (a late report two restarts back) moves the boundary; the records are not an input. An oracle that wants the history accumulates the hand-backs.
- A row is final when its segment leaves the line: a future rule that revised a past cut could not correct the Manifest.
- Past N, a segment's channels and command are nowhere; command-to-segment reconstruction past N needs separate retention. If KL-7's clock list is ever bounded too, nothing per segment remains past N.
- UHD's live-plan rows exist only after the stop's record; a Run whose stop never reaches it has the hand-back rows only.
- Transmit lines must stay unpruned (or one segment long): six readers take `plan.first()` as the clock's segment. A transmit `Stop` that one day changes a plan (say, a mid-Run transmit restart) must be booked again, with its own prune.
- UHD's plan is no longer one object at the stop: a reader assembles it from `segments` (the parity helper already sorts, `parity.rs:911`).

## 9. Tests and mutation rows
**S1, timeline (pure) and the UHD rows.**
- `rm_26_a_pruned_line_plans_as_one_that_keeps_every_item` (`crates/ezsdr-radio/tests/timeline.rs:261`, 1 000 sequences, both directions, refusals): accumulate the hand-backs and assert `returned ++ pruned.plan == full.plan` after every prune, booking and refusal; prune twice in a row before each booking (once at the same boundary, once later) to pin consecutive prunes. The same for `rm_25_a_pruned_line_with_a_refused_segment_…` (`:712`).
- `rm_26_a_pruned_line_keeps_few_items` (`:321`): `line.plan.len() <= 2` throughout; then a final `prune(i64::MAX)`: 10 000 segments returned in origin order and one left running, replacing `plan.len() == 10_001`.
- UHD on FakeDevice: three restarts and a stop give one row per segment with RM-43's fields and `ticks_per_sample`, and no `plan` row; N = 2 with five restarts on each of two streams keeps each stream's first 2 rows and counts 4 omitted each; a prune after the end pushes nothing (`Streams` unit test); uhd-control panicking after it returned writes the rows once (UR-16); a start refused before uhd-control ran leaves `segments: []`; a loss, then a stop, cuts the rows at the loss, once.
- Helpers: `uhd_plan` (`parity.rs:895`) reads `segments` with the Mock's parser (one function, Fable M1); `fake.rs`'s `plan_row` / `plan_stream` and `mod.rs`'s `assert_one_plan_row` are rewritten (about 30 call sites); the differential's oracle (`rx/differential.rs:1237,1274`) is the `segments` rows so far followed by the live line's plan, since `Provider::stop` does not run there, and it asserts no `segments` omission (Astra).
- Parity at N = 2, five restarts, an orderly stop: both Providers keep the same first rows and count the same omissions.

**S2, UHD lifecycle (risky; the brief's sequences).**
1. 1 000 × (Stop → `start_rx` → Stop before its origin) on a linked stream: line items, configurations and plan stay at or below a small constant; no row for a cancelled segment.
2. 1 000 refused restarts (configure fails): the same bounds; no row for a refused segment.
3. 10 000 Stops of a stopped stream, and starts and Stops on a channel-less linked stream: the same bounds.
4. 1 000 `start_rx` on an unlinked stream, and `start_rx(at = i64::MAX)` refused at booking (extending `control.rs:2110-2120`): no configuration left.
5. A start booked ahead of an idle owner: its item and configuration stay until it begins, and a device refusal then still books (kills the boundary `now` without `e(next.by)`).
6. A refusal while the stop joins the receive owners: the owner blocked in configure (a FakeDevice hook), `Provider::stop(Orderly)` books its end after the origin, the configure fails: no row for that segment, at N = k and N = k + 1 where k rows come before it (Astra M3).
7. A refusal before the end: no row; the next segment's row is there.
8. Stage order (`ur_26_the_stages_enqueue_and_decide_in_order`): no live-plan row at the first transmit send; all after the receive stage.
9. A receive owner left detached: rows written once; a refusal after the record leaves its row (the stated exception).
10. 1 000 transmit Stops: the transmit line holds at most its end; `tx_stop_applied` rows and `tx_stops_applied` unchanged.
11. A `start_rx` in flight at a loss: at most one item after it.

**S3, MockRadio.**
1. A linked stream restarted 10 000 times: line items, plan and snapshots at or below a small constant; rows are the first N; `record_bound` counts the rest.
2. The same for an unlinked stream and a channel-less one, and for cancelled restarts and Stops of a stopped stream.
3. Three restarts: `stats.rx_stops_applied == 3` and each row's `ended_at` is its cut's instant (Fable m3).
4. A tail across a step: a Stop between two sample instants, the step ending before the cut's instant; the next step delivers up to the cut.
5. A restart with a new frequency whose start lead spans a step's end: the row's `values` and the channel model's frequency are the snapshot's.
6. Unchanged and green: `rm_26_the_timeline_against_mockradio` (1 000 sequences against an unpruned oracle), the MR-18, MR-21, MR-25 and MR-34 tests, VH-8.

**Mutation rows.** New: `prune` without the drain, and returning `[]` (S1 invariant); the end guard removed (prune after the end); hand-backs not pushed, live plan not pushed (S1 rows); the UHD boundary `now` only (S2.5); the record before the receive join (S2.6); the configuration inserted before booking (S2.4); the transmit Stop booked (S2.10); the Mock prune before `rx_settle(k, u)` and its stored-cut guard removed (S3.3); `rx_cut` ignoring `Rx.cut` (S3.4); snapshots kept by kept item (S3.5); the Mock prune removed (S3.1). Kept: J48, J49, J51, J56, P1063 (re-anchored if they move). Removed: P503. Unchanged: N47S3-18.

## 10. Staging and risk
- **S1, timeline and UHD rows** (O1, O2): `prune` hands back and drains; `Streams::prune` pushes rows and does nothing after the end; `Records.segments`; the record pushes rows at today's instant and place; the trigger stays in `finish_locked`. No transitional code (Fable m6). RM-25, RM-43, UR-30, KL-46 text. Not risky alone: no lifecycle moves.
- **S2, UHD lifecycle**: the prune moves to the idle `begin`; the record moves after the receive join; configurations after booking and by `Line::names`; no transmit Stop booked. UR-17, UR-25, UR-26, UR-30 (instant), the §6 row. Risky: when items leave a line and when the record is taken, across uhd-rx and `Provider::stop`.
- **S3, MockRadio**: the step-end prune, the stored cut, snapshot retention, the kept-row index. MR-25, MR-27 text. Risky (a lifecycle); independent of S2.
- At landing: `failure-mechanisms.md` counts #145 under `mech:per-run-list-unbounded` (the issue carries only `area:stream-timing` today); note 55 §12 (`:258`) points here; two new issues (PendingReport, the clock registry scan).

Recommendation: one risky step in three sub-steps, with a test plan covering S2's eleven sequences and S3's five, reviewed by Sol before S2's code.

## 11. Files a step would edit
- `crates/ezsdr-radio/src/timeline.rs`, `crates/ezsdr-radio/tests/timeline.rs`
- `crates/ezsdr-mock-radio/src/lib.rs` and its tests (`crates/ezsdr-mock-radio/tests/`)
- `crates/ezsdr-radio-uhd/src/provider/`: `core.rs`, `core/records.rs`, `control.rs`, `mod.rs`, `rx.rs` (tests reading `line.plan`, e.g. `ur_17_an_ended_segment_prunes_the_items_before_it`, `:5239`), `rx/differential.rs`, `replay/owner_tests.rs` (`i148_d2`)
- `crates/ezsdr-radio-uhd/tests/fake.rs`, `crates/ezsdr-acceptance/tests/parity.rs`
- `design/07-radio-model.md` (RM-25, RM-43, Changes), `design/09-mock-radio.md` (MR-25, MR-27, Changes), `design/18-uhd-radio.md` (UR-17, UR-25, UR-26, UR-30, §6, Changes), `KNOWN_LIMITATIONS.md` (KL-46)
- `plan/maintenance/tools/mutations.json`, `plan/maintenance/failure-mechanisms.md`, `plan/phase8/55-provider-memory-bounds.md` (§12 pointer)

Overlap with #147: nothing in `ezsdr-radio/src/staging.rs`. design/07, 09 and 18 and `KNOWN_LIMITATIONS.md` may overlap in text, so this step rebases after #147 lands.

## 12. Not verified
- No build and no test run. `Segment`'s size and the clone cost are INFERRED.
- The reader lists come from the greps cited; a reader reached under another name would be missed.
- That a MockRadio step's `u` never decreases, and that no thread takes the records lock before the streams lock.
- UHD source on report timing (§4.6).
- Noticed, not #145 (INFERRED): under `abort` MockRadio books the end with the `undelivered` of its running segment even when that one is settled and the line's running segment is a newer, booked-ahead one (`lib.rs:1536-1540`), which `cut` then applies to the newer segment (`timeline.rs:480`); UHD filters its floor by the segment the end cuts (`core.rs:633-634`). This design leaves `running`'s lifecycle as it is so as not to change it (alternative I).

## Revision 1 — changes

| Finding | Disposition |
|---|---|
| Astra M1: cancelled or refused restarts and Stop loops never reach a prune trigger; native components send Stops continuously | Adopted. The triggers no longer wait for a segment (§0.2, §4.2, §4.3): MockRadio prunes before each step's instant, uhd-rx at each idle read of the plan, which covers cancelled, refused and redundant commands and unlinked and channel-less lines. The conditions Astra lists are kept: an owner's claim (no prune while uhd-rx holds a segment; `before ≤ e(next.by)` keeps the claimed start), refusal eligibility (the same), fault order (Mock faults fire before the step's prune), the previous cut (`State.previous` folds), the delivered floor (no prune while held; Mock's settled cut in `Rx.cut`) and the snapshot of a start still refusable (§4.5). Outstanding work against history: §5.1. Tests S2.1–3, S3.1–2. v1's §5.5 class-C exemption withdrawn (§1, last paragraph) |
| Astra M2, Neon M1, Fable m5: `take(start.out)` leaves `Line.plan` stale | Adopted: `prune` drains the handed-back prefix from `plan` in the same call, with a `debug_assert` that it is a prefix (§4.1); the S1 test asserts the concatenation after every prune, consecutive prunes included |
| Astra M3: a refusal after the stop's record; weigh Fable M2's guard | Adopted as one rule (§4.3, alternative F): nothing is pruned once the Run has ended, and `Provider::stop` writes the remaining rows after the receive join. The guard alone keeps a segment refused during the stop; the move alone lets a detached owner prune after the record and fold end items `undeliver` reads. UR-30's instant changes (UR-26 text, stage-order test); the detached-owner exception is stated. Tests S2.6 (at N and N + 1), S2.7–9 |
| Astra M4, Neon M2: configurations kept for failed bookings and unlinked streams | Adopted: inserted only when `book` returns true, in the same section (§4.5); S2.4 |
| Astra minor: `prune`'s membership search | Adopted: `retain` by instant (§4.1); retention by `Line::names` scans the few planned segments |
| Astra minor: the 10 000-cycle test needs a final drain | Adopted (§9 S1) |
| Astra minor: KL-7's paragraph is at `:105`; `ClockRegistry::end` scans every clock record | Adopted: citation fixed; the guarantee is scoped to Provider timeline history (§1 last row, §0.6); the scan is filed as its own issue (`mech:per-run-list-unbounded`) |
| Astra minor: the differential's oracle | Adopted: hand-back rows followed by the live line's plan, without `Provider::stop` (§9 S1) |
| Astra: proof for the new retirement path; impossible later | Adopted: §4.2 and §4.3 *why it is safe*; §8 adds command-to-segment reconstruction past N and history through `Line` |
| Fable M1: one section name, two row shapes (O2) | The owner revised O2 to Fable's alternative. RM-43 states the shared fields once; UHD adds `ticks_per_sample`; the parity helpers share one parser |
| Fable M2: no prune once the streams have ended, instead of `Option<Bounded>` and `take()` | Adopted, combined with Astra M3's record move (alternative F). Rows go into a plain `Records.segments`; nothing moves between threads |
| Fable m1: the receive twin of the transmit Stop | Rejected (alternative G): the general prune folds an inert receive Stop within a step or about 1 ms; transmit lines are never pruned, so the transmit change stays |
| Fable m2: a start that never gets a segment is never pruned, nor its snapshot | Adopted through the general prune and `Line::names` retention (§4.5); S2.1, S3.2 |
| Fable m3: pin the order the Mock trigger rests on | Adopted in a new form: the prune now runs after `rx_settle(k, u)` at the step's end; S3.3 and the mutation rows (prune moved before `rx_settle`, guard removed) pin it |
| Fable m4: a segment cut at its origin has a Mock row and no UHD row | To the owner as O3 (recommended: keep and state it in RM-43; alternative H rejected); the parity case at N = 2 uses an orderly stop |
| Fable m6: S1's transitional list is throwaway code | Adopted: S1 is the timeline and the UHD rows; S2 the UHD lifecycle; S3 MockRadio (§10) |
| Fable m7: `sequence` values shift with the transmit Stop change | Adopted: stated in the contract (§2) and in RM-43 ("an order") |
| Fable m8: the `"plan"` kind left in a test; `rx_segment` overlaps the row | Adopted: `"plan"` removed from `core/records.rs:246`'s list; `rx_segment` kept for its begin instant (§4.3) |
| Fable: `start_rx` after a loss not checked | Checked: the loop drops every Action once it sees the loss (`control.rs:398`) and Stops re-check under the lock (`:477,519`); `start_rx` does not, so at most one in flight is booked (§4.3); S2.11 |
| Fable: impossible later | Adopted into §8 (`Line.plan` not history, rows final, UHD rows only at the stop, transmit lines unpruned) |
| Neon M3: `finish_locked` loses `by` for a segment cut with no sample; no-segment loops; class C misread | Adopted: `finish_locked`'s prune is deleted and the idle prune needs no `by`; its boundary is clamped to `now` and the next start as Neon asks (§4.3); class C withdrawn (§1) |
| Neon minor: is `segments` written when empty? | Adopted: always, `[]` when empty, as `applied` and MockRadio's `segments` (§2, §4.3) |
| Neon minor: MockRadio scans the `segments` rows per segment | Adopted: the kept row's index in `Rx` / `TxClock` (§4.2) |
| Neon minor: a refusal after the record (pre-existing) | Adopted with Astra M3; the detached-owner exception stated (§2, §5.7) |
| Neon minor: spell `direction`; `stats.rx_segments` counts restarts only | Adopted: RM-43's `"rx"` / `"tx"`; UR-30 and KL-46 name `rx_segments` as restarts (§2, §6) |
| Neon minor: `i148_d2`'s transmit line check becomes vacuous | Adopted: its item count narrows to the receive line (§4.4) |
| Neon: impossible later (a transmit Stop log) | Adopted into §8 |
