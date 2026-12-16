# #156 brief — a stream's radio events are timed on its SampleClock (RM-11), on the UHD Module as on MockRadio (2026-12-16)

Issue: #156 (`mech:radio-rule-implemented-twice`). Base `85eb6d45`, branch `work/i156`. Owner (2026-12-16): the UHD Module follows RM-11 and MockRadio; RM-11 is not
relaxed. Test plan: [i156-test-plan.md](i156-test-plan.md). Sketch (2026-12-16, `/tmp` copy, removed): with §3's code `ezsdr-radio-uhd --lib`
passed 1502 of 1503, the one failure being `sc_25_the_underflow_event_carries_its_own_instant`, which pins today's root stamp (updated in the test plan);
every new assert failed on the base and passed with the fix; `rp_s2_parity_…` passed with the parity assert.

## 1. Risk

**Not risky** (AGENTS §9 step 1): no queue, deadline, identity, lifecycle, FFI ownership or fake/hardware boundary changes. Only the clock domain of
an event's `time` changes; the instant each site reads (`now` or the report's tick) stays the same. The helper takes the clock registry's read lock
only, never `streams`, so lock order and UR-25 (`assert_line_free` in `emit_routed`) are untouched. Steps 2–3 skipped; failing-first tests anyway.

## 2. Sites (base line numbers; found by content: every `stream_node(Dir::Tx|Rx, …)` emit and every `core.at(core.now())` fallback in `src/provider`)

| # | Site | Event(s) | Today | Correct |
|---|---|---|---|---|
| A | `tx.rs:1330` `Tx::time_error_resuming` (callers 753, 1335, 1341, 1476, 1482, 1666) | `TIME_ERROR` send_asap, refused, drop, plan_violation, late_at_device | `Core::emit`: root `now` | `now` on the tx clock, floored |
| B | `tx.rs:1610-1613` `Tx::report` | `TX_UNDERFLOW` starved/lost | tick → tx clock (floored); no tick, or Tx's `clock` already `None` → root `now` | tick, or else `now`, on the tx clock, floored, also after the clock ended |
| C | `control.rs:693` `book_burst`'s `time_error` (calls 897, 903, 908) | `TIME_ERROR` at receipt, host and Replay radios | `Core::emit`: root `now` | `now` on `clock` (in scope, line 637), floored |
| D | `replay/tx.rs:925` `ReplayTx::time_error_at` (calls 918, 939) | `TIME_ERROR` send_asap/drop/plan_violation at the claim | `Core::emit`: root `now` | `now` on the tx clock, floored |
| E | `replay/tx.rs:1215-1218` `ReplayTx::tell_ending` (tickless calls 1107, 1179, 1191, 1201) | `TX_UNDERFLOW` device/starved/lost, `TIME_ERROR` late_radiated | tick → tx clock; no tick → root `now` | tick, or else `now`, on the tx clock, floored |
| F | `rx.rs:632` `Rx::receive`, `RxRecv::LateCommand` | `LATE_COMMAND` from the receive stream's node | `Core::emit`: root `now` | `now` on the segment's clock once a block registered it (`stream.handle.is_none()`, as `emit_tail`, `rx.rs:426-427`), else root |

Left alone: `rx.rs:492` `START_LEAD_SHORT` (before the segment starts: root is right); `rx.rs:427,826,838` (on the segment's clock already); `mod.rs:826`,
`core.rs:1221,1258`, `control.rs:925` (device node). F is the receive side of the rule: spec 18 line 395 has UHD report a late restart after the stream's
`RX_OVERFLOW`, i.e. after blocks (INFERRED, as the spec says). **MockRadio** is right already and does not change: `TIME_ERROR` at `now_tx = convert(now,
tx_domain).floor()` (`lib.rs:2202`, `emit_late_burst` 1289-1293) or the block's first sample (2536); `RX_OVERFLOW` per RM-11 (1694); no `TX_UNDERFLOW`.

**Can the clock be ended or replaced mid-Run?** No replacement: a transmit stream's clock is "none or one" (`core.rs:410`), registered at `arm`
(`mod.rs:797-800`) and copied into `Streams` at `Control::new` (`control.rs:376-379`), which nothing clears. It can **end**: a cut ends it in the
registry (`core.rs:828`) and Tx drops its copy (`end_clock` `tx.rs:1530`, `halt_failed_reopen` 1097), after which a report went to the root even with
a tick. RM-11 allows the root only *before* a clock exists, so events after the end stay on the ended clock. The Kernel's conversion does not read `ended_at` (VERIFIED: `domain.rs` reads it only in `register` and `end`). `ReplayTx.clock` is never cleared (VERIFIED).

## 3. The helper — decision: one `Core` method in the UHD crate; nothing new in `ezsdr-radio`

`crates/ezsdr-radio-uhd/src/provider/core.rs`, immediately before `pub fn emit(` (line 1201):
```rust
    /// RM-11: root tick `t` as the time of an event of the stream whose SampleClock is `clock`: the sample at or before `t` on it (the Kernel's
    /// conversion, floored, as MockRadio's `now_tx`), or `t` on the primary root while the stream has none.
    pub fn event_time(&self, clock: Option<ClockDomainId>, t: i64) -> TimePoint {
        let root = self.at(t);
        // fits (#155): UR-40 keeps `t` and the clock's origin within 2^63 of each other, so the conversion never fails and the root is reached only with no clock.
        clock.and_then(|domain| self.clocks.convert(root, domain).ok()).map_or(root, |converted| converted.floor())
    }
```
- **Rounding:** floor. This is TM-4's `Converted::floor` (`point.rs:335-345`, Euclidean, so a time before the origin floors to a negative sample).
  MockRadio's `now_tx` calls the same function, and so does the report-tick formula it replaces (`(tick - origin).div_euclid(n)`). Both Providers now call one Kernel function, so the rounding is not written twice.
- **Why not `ezsdr-radio`:** the conversion is already shared, since it is the Kernel's. What is left is RM-11's domain choice, one argument. MockRadio's
  `now_tx` cannot call the helper: it sits in `instants()`, where a failed conversion refuses the booking (MR-17), and a root fallback would change Mock.
  As in note 36, the parity case (test plan §2) pins the agreement between the Providers.
- **Fits:** under #155's R-T, `now`/report ticks are in `D`, the origin in `D'`, so `|t − origin| < 2^63`; the Kernel computes in i128 and errs only
  outside i64, impossible for n ≥ 1. The root is reached only with `clock == None` (no channel: no bursts; a receive segment not yet registered, or
  whose registration failed, `rx.rs:732`, where the conversion errs to the root as `emit_tail` does).

**Site edits** (exact code; formatted output of `cargo fmt`):
- A, `tx.rs`: add the field `/// The stream's SampleClock, kept after `clock` ends: its events stay on it (RM-11).` `sample_clock: Option<ClockDomainId>,`
  after `clock: Option<Clock>,` (line 207). Initialise it as `sample_clock: clock.map(|c| c.domain),` after `clock,` in `Tx::new` (line 296). In `time_error_resuming`, line 1330 becomes
  `self.core.emit_at(&self.core.stream_node(Dir::Tx, self.k), kinds::TIME_ERROR, Severity::Error, payload, self.core.event_time(self.sample_clock, self.core.now()));`
- B, `tx.rs:1610-1613`: the `match` becomes `let time = self.core.event_time(self.sample_clock, report.tick.unwrap_or_else(|| self.core.now()));`
  (keep the `// fits (#155)` comment above it).
- C, `control.rs:693`: `self.core.emit_at(&self.core.stream_node(Dir::Tx, k), kinds::TIME_ERROR, Severity::Error, payload, self.core.event_time(Some(clock.domain), self.core.now()));`
- D, `replay/tx.rs:925`: `self.core.emit_at(&self.core.stream_node(Dir::Tx, self.k), kinds::TIME_ERROR, Severity::Error, payload, self.core.event_time(self.clock.map(|c| c.domain), self.core.now()));`
- E, `replay/tx.rs:1215-1218`: `let time = self.core.event_time(self.clock.map(|c| c.domain), at.unwrap_or_else(|| self.core.now()));`. Update the doc comment
  at 1210 from "stamped with the report's tick when it has one" to "timed on the stream's SampleClock at the report's tick when it has one, else at now (RM-11)".
- F, `rx.rs:632`: `self.core.emit_at(&self.core.stream_node(Dir::Rx, self.k), kinds::LATE_COMMAND, Severity::Warning, payload, self.core.event_time(stream.handle.is_none().then_some(stream.clock.domain), self.core.now()));`
  (`cargo fmt` breaks it over seven lines).
No `use` changes are needed (already imported in `core.rs`, `tx.rs`, `replay/tx.rs`).

## 4. Operation sequences (expected outcomes; Fake unless named)

1. A late `send_asap`/`drop` burst at receipt, host or Replay radio (C), or at uhd-tx's dispatch (A): one `TIME_ERROR` at floor(now) on the tx clock. VERIFIED (sketch).
2. A device `TimeError` report (A, `late_at_device`) keeps its instant, `now` (not the report's tick), now on the tx clock.
3. An `Underflow`/`SeqError` report (B): with a tick, unchanged (tick floored on the tx clock); without one, `now` floored on it; after the
   clock ended, either kind stays on that clock. VERIFIED (sketch).
4. A Replay booking late at its claim (D), and a Replay repeat ended by failing drains or a chain the owner finds dry (E, no report): `now` floored on the tx clock. VERIFIED (sketch).
5. A missed timed receive start after a block registered the segment's clock (F): `LATE_COMMAND` at `now` on that clock. Before any block: the root, unchanged. VERIFIED (Fake). That the X310 reports it after blocks: INFERRED (spec 18 line 395).
6. MockRadio: unchanged. Mock and UHD agree on domain and floor (parity case). VERIFIED (sketch).

## 5. Refusals, Manifest, hardware

- **No new refusal**, no payload change (EA-16 untouched).
- **Manifest:** the schema is unchanged. In `events.delivered`, the UHD Module's `time` of these events changes from root points to sample-clock points,
  which is already a legal `TimePoint`. `schema_freeze` is unaffected. Readers: `measurement.rs:3847` `point_root_tick` (used by `h4.rs:318` and
  `multichannel.rs:879` for `TX_UNDERFLOW`) accepts either domain (VERIFIED). `hardware.rs:325` reads only `DEVICE_LOST`. No Python reader
  (`python/ezsdr`, grep). No bench script reads these times (the `bench/` hits are result files only).
- **Hardware tests:** none changes; no bench run needed. **Parity:** one assert added to `rp_s2_parity_…` (test plan §2); no other reads these times. **KNOWN_LIMITATIONS:** none.

## 6. Spec edits (DA-1; one Changes row per spec, 2026-12-16, `[#156](https://github.com/k3komatsu/Ez-SDRv4/issues/156)`)

- `design/18-uhd-radio.md` UR-28 (line 535): "…with time the report's tick in the transmit clock (floored), or `now` when it has none." becomes "…with
  time the report's tick, or `now` when it has none, in the transmit clock (floored), also after that clock ended (RM-11)." UR-28d (line 569):
  "`device` and `starved` endings emit `TX_UNDERFLOW` with that cause, stamped at the report's tick" becomes "…timed at the report's tick, or at `now` when
  no report told the ending (failing drains, a chain the owner finds dry), in the transmit SampleClock, floored (RM-11)". Changes row: "UR-28, UR-28d |
  #156: a transmit stream's events are timed on its SampleClock (`now` floored when no tick), also after the clock ended, as RM-11 and MockRadio".
- `design/07-radio-model.md` RM-11 *Test:* line (line 144): before "; none named for…" add "; the time on the stream's SampleClock by
  `rm_11_a_late_drop_at_dispatch_is_timed_on_the_transmit_clock`, `ur_21_a_burst_before_its_clock_s_origin_is_late`,
  `rp2b_s13_slow_upload_is_late_at_the_claim_and_the_policy_decides`, `rp2b_k02_drains_that_keep_failing_tell_a_device_underflow`,
  `rm_11_a_missed_start_after_a_published_block_is_timed_on_the_segment_s_clock` and, across the Providers, `rp_s2_parity_an_at_before_the_earliest_start_moves_to_it_or_is_dropped_by_the_same_rule`,
  and on the primary root before one exists by `ur_17_the_missed_start_lead_is_measured_from_the_decision_s_now`". The rule text is unchanged. Changes row: "RM-11 | Test line names the tests of the event's time (#156); no change of rule".
- `design/02-stream-contract.md` SC-25 *Test:* (line 259): "and the Authority's `now` when the report carries none" becomes "and the Authority's `now`
  on that SampleClock, floored, when the report carries none, also after the clock ended". The §8 row (line 444): "then the Authority's `now`" becomes "then the
  Authority's `now` on the sending SampleClock, floored, before and after the clock ends". Changes row: "SC-25, §8 `sc_25_…` | #156: …".
- `rules.py` must pass; every cited test name must exist.

## 7. Process

- **Ledger:** append #156 to `mech:radio-rule-implemented-twice` (18 → 19): UHD stamped transmit events in the root where Mock used the tx clock; both now
  call the Kernel's conversion, pinned by a parity case. Note 36's pattern (one rule plus a parity test), so no new design note (orchestrator may overrule).
- **Implementer:** DeepSeek on the fixed plan (§3, then the test plan, `cargo fmt --all`, `chmod 644`). **Review:** Neon alone (mechanical). Gate: `gate.py --mutation all --base 85eb6d45`.
