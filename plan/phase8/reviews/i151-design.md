# #151 design note — bounding `PendingReport.joined` (UR-28) (2026-12-16)

Base `6ea117c3`, branch `work/i151`. Issue #151 (`mech:per-run-list-unbounded`, `area:uhd-async-reports`); found in note 57 §4.6 (`plan/phase8/57-receive-segment-history.md:119-120`).
Mechanism: the ledger counts 7 (#151 among them); the third strike was answered on 2026-12-11 by note 55 (one first-N-with-count bound, `plan/phase8/55-provider-memory-bounds.md:12`), and the ledger asks each open issue for "its own design under note 55's bound" (`plan/maintenance/failure-mechanisms.md:25`). This note is that design; it adds no strike.

## 1. Question for the owner

Which Kernel bursts a late device report names when one device burst carries very many. Everything else (names, tests, staging) is the orchestrator's.

## 2. Facts

| # | Fact | Tag |
|---|---|---|
| F1 | `join_burst` pushes one `TimePoint` (16 B: `NodeId(u32)`, `local: u32`, `i64`) per Kernel burst whose first send continues the open device burst (`crates/ezsdr-radio-uhd/src/provider/tx.rs:452-458`, called at `:849,865,907`). Only `retire` removes it, when every channel position of the device burst is retired (`:462-500`). | VERIFIED (code) |
| F2 | The radio checks a packet's time only in `ST_TIME_CHECK`, which it enters from `ST_IDLE`: at a device burst's start, or after an underrun, an EOB or a late drop returned it to idle. While transmitting it never checks time; it reports `ERR_TX_UNDERRUN` when data runs out and `ERR_TX_EOB_ACK` at the EOB (UHD 4.10 `fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_tx_core.v:299-410`, copy in `/tmp/uhd410-src`). | VERIFIED (UHD source) |
| F3 | So the first report that reaches a device burst is: a `TimeError` right after its start when the head was late; an `Underflow` anywhere when it starved; a `BurstAck` at its end otherwise. Later `TimeError`s of the same burst (one per channel per send, 34 for one late burst on the bench, `plan/phase7/bench-results.md:413`) find it already told (`told`, `tx.rs:150,482`). An `Underflow` retires it silently and marks it told (UR-28, `tx.rs:1627-1628`). | VERIFIED (F2 + code); the per-send count VERIFIED on the bench at 1 MS/s |
| F4 | Every payload send is timed (UR-22, `design/18-uhd-radio.md:423`). A late head is dropped with everything handed into its device burst (KL-45; bench H4 VERIFIED at 1 and 10 MS/s, INFERRED at 100 MS/s, `plan/phase8b/reviews/tx2-design.md:479`). The `TimeError` abandons the device burst (UR-22, `tx.rs:1647-1648,1669-1671`), so no burst joins it afterwards. | VERIFIED / INFERRED as tagged |
| F5 | Hence a genuine late report names the head plus the bursts whose first send went before the report was read: those starting within about `late_by + W` of the head (`W` = `tx_in_flight_ns` = 10 ms on `x3xx`, `crates/ezsdr-radio/src/x3xx.rs:440`). Each of them really was dropped, so today's naming is correct and short. | INFERRED (bounded by the window; report latency unmeasured) |
| F6 | The list grows without bound only in an on-time chain: no report comes until the EOB, so every joined entry stays for the chain's life and is never read, except in one case: an acknowledgement lost, then a later `TimeError` with a tick past the chain's start names every burst of the played chain late (`mt3_a_played_burst_whose_ack_was_lost_is_named_late_by_a_later_time_error`, `crates/ezsdr-radio-uhd/src/provider/tx/tests/mt3.rs:108`; KL-45 already says the Module may name a burst that played). | VERIFIED (unit test); how often an ack is lost on hardware INFERRED, unmeasured |
| F7 | MockRadio never emits `late_at_device` or `TX_UNDERFLOW` and never underflows (`design/09-mock-radio.md:148`, `KNOWN_LIMITATIONS.md:267`; no emitter in `crates/ezsdr-mock-radio/src/lib.rs`, whose only `TIME_ERROR`s are RM-14's at `:1289-1293` and MR-24's at `:2527-2536`). No parity case covers this; no choice here changes MockRadio. | VERIFIED (code, spec) |
| F8 | `TIME_ERROR` bodies are already bounded in the Manifest: the first N per (source, kind) are delivered, the rest counted exactly (RS-34a, default 1000). A fan-out spends that allowance, so later `send_asap`/`drop` bodies of the stream can be left out. | VERIFIED (spec) |

**What the Manifest shows today** for a joined run of N bursts whose head is late (F3–F5; `mt3_a_late_device_burst_names_every_kernel_burst_joined_into_it`, `mt3.rs:147`; `ur_28_two_joined_bursts_a_late_report_reaches_are_both_told`, `crates/ezsdr-radio-uhd/tests/fake.rs:4580`): one `TIME_ERROR { late_at_device }` for each of the k+1 bursts handed before the report was read, all with the same `late_by_ns` (from the head's start) and the same `resumes_at`; one `async` row per channel per dropped send (RM-42-bounded); one `rejected` note `UR-22: the device dropped the burst late; burst not resumed`; the bursts not yet handed go out as a new device burst. Nothing names the remaining N−k−1.

**How large N gets.** Growth needs back-to-back `send`s (a repeat is one Kernel burst; only its switches join). Per hour, N = rate × 3600 / X for sends of X samples: at 100 MS/s, X = 65 536 gives 5.5 M entries, 88 MB (up to twice that in `Vec` capacity); X = 10^6 gives 0.36 M, 6 MB. At 200 MS/s a host-fed transmit underflows every few tens of seconds (KL-5), and each underflow retires the list. Whether a client books 1 500 sends a second for an hour is INFERRED.

## 3. Alternatives

| | What a late report names | Events per dropped device burst | Memory per open device burst | Spec | Mock |
|---|---|---|---|---|---|
| **C (recommended): first N named, rest counted** | the head and the first N joined bursts, exactly as today; past N, the rest go in a new exact counter `stats.tx_late_unnamed` (name the orchestrator's) | min(k, N) + 1: unchanged in every case F5 allows | at most N × 16 B (16 KB at the default 1000, 1.6 MB at 100 000) | UR-28 one clause; UR-30 adds the counter (present from the start at 0); KL-45 one clause; RM-11 unchanged | none (F7) |
| B: head + count | the head only, with a new payload member `joined: k` | 1 | O(1) | RM-11 and RM-22 payload change, schema regenerated (no version bump before freeze); UR-28, KL-45 rewritten | none |
| A: head only, joined entries dropped once their start is past | the head only | 1 | O(1) | RM-11's "per burst" withdrawn; UR-28 rewritten | none |

N in C is the existing binding key `record_rows_per_kind` (UR-5, RM-42; default 1000, 1..=100 000): no new knob, and the same first-N-with-count shape as RM-42 and RS-34a, as note 55 asks. A ring (last N) is rejected for the reason note 55 gives (`55-provider-memory-bounds.md:106`).

**Why C.** F2–F5 show that a genuine late report names only the bursts handed inside one in-flight window, all of them really dropped, so today's naming is right and already small; the list only grows where nobody reads it (F6). C bounds the memory and changes nothing a user sees in any realistic case. Past N, the only path is F6's lost acknowledgement, where naming fewer played bursts is better, not worse. Code: one length check in `join_burst`, one counter in `PendingReport`, one `stat` call where the late burst is told.

**Rejected.**
- **B**: it changes every late joined case, including the 2-burst ones, to fix memory that C already bounds at 16 KB. Users would lose the exact targets they have today and would have to rebuild them from `bursts` rows (themselves bounded by RM-42). It also costs a schema change and rewrites five landed tests (`mt3_a_late_device_burst_names_every_kernel_burst_joined_into_it`, `mt3_the_fake_drops_a_late_joined_device_burst_whole_and_both_bursts_are_named`, `mt3_a_joined_burst_whose_first_send_failed_is_still_named`, `mt3d_a_switch_that_joins_a_resumed_part_is_named_with_it`, `ur_28_two_joined_bursts_a_late_report_reaches_are_both_told`).
- **A**: bursts the device really dropped would get no event and no count; a reader could no longer tell a dropped joined burst from the new chain behind the abandon.
- **Time-based cut-off** (forget joins once the head is more than some margin in the past with no `TimeError`): needs a report-latency constant nobody has measured, and `late_by` has no upper bound, so it could leave a really dropped burst unnamed.

## 4. UX 3-question check (option C)

1. **What does the user see?** The same `TIME_ERROR { late_at_device }` events as today. Only when more than `record_rows_per_kind` Kernel bursts joined one device burst are the head and the first N named and the rest counted in `stats.tx_late_unnamed`.
2. **Can they act on it?** Yes, as today: KL-45's advice (keep the lead up; compare what was received with what was booked; do not count events) stands. A nonzero counter shows that one long chain was reported late, almost always the lost-acknowledgement case.
3. **Is it surprising?** Only past N, which no late start inside the 10 ms window reaches; it then follows the same first-N-with-count rule users already meet in `bursts` (RM-42) and `events` (RS-34a).

## 5. If the owner takes C (orchestrator's part)

- Risk: INFERRED non-risky (no queue order, deadline, identity, lifecycle, FFI or fake/hardware boundary changes; only what one correlation keeps). Orchestrator to confirm.
- Tests: a unit test on `unit(1)` with N = 2: five joins keep `joined.len() == 2`; a late report names three bursts (head + 2) and adds 3 to `tx_late_unnamed`. The counter is 0 from the start. The existing joined-naming tests stay unchanged. Mutation rows: the cap's comparison, the count, and the stat call.
- KL-45: one clause on N and the counter, in the same commit.
