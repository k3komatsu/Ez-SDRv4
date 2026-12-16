# #156 test plan — the event's time on the stream's SampleClock (2026-12-16)
Brief: [i156-brief.md](i156-brief.md). Base `85eb6d45`. Run in a `/tmp` sketch: each test fails on the base at `// FAILS ON BASE` (the event is
on the root) and passes with brief §3. Copy the code exactly; rigs are the tests' own, values exact (manual clocks). `cargo test -p ezsdr-radio-uhd --lib <name>`. `cargo fmt` splits the joined statements below.
## 1. Unit tests (`crates/ezsdr-radio-uhd/src/provider/…`, all inside each file's existing `mod tests`)
**Site A — new test** in `tx.rs`, directly after `fn ur_21_first_dispatch_rechecks_all_late_policies` (its rig, origin made non-zero):
```rust
    #[test]
    fn rm_11_a_late_drop_at_dispatch_is_timed_on_the_transmit_clock() {
        // RM-11 (#156): uhd-tx's TIME_ERROR at now on the stream's SampleClock, floored: (8 000 000 - 1 000 003) / 200 = 34 999.985.
        let (core, device, time, events) = super::super::test_support::rig();
        core.device.tx_open(0, &[0]).unwrap(); device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
        let clock = core.register(Dir::Tx, 200, 1_000_003).unwrap();
        let (_to_tx, cmds) = std::sync::mpsc::channel(); let mut tx = Tx::new(core.clone(), 0, cmds, Some(clock), Channels::first(1));
        give(&mut tx, held(&clock, 20_000, 10_000, LatePolicy::DropAndFlag));
        time.advance_to(core.at(core.ticks(40_000_000))).unwrap(); assert!(tx.step());
        let errors: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|e| e.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
        assert_eq!((errors.len(), &errors[0].payload["outcome"]), (1, &serde_json::json!("drop")), "{errors:?}");
        assert_eq!(errors[0].time, TimePoint::new(clock.domain, 34_999), "{errors:?}"); // FAILS ON BASE
    }
```
**Site B — edit** `tx.rs` `fn sc_25_the_underflow_event_carries_its_own_instant`. Replace its last four lines (from `// A report with no tick is still timed: at the Authority's now.`
through `assert_eq!(underflow(&events).time, core.at(now));`) with:
```rust
        // No tick: the Authority's now on the sending SampleClock, floored (RM-11, #156): (2 200 000 - 1 000 003) / 200 = 5 999.985.
        assert_eq!(core.now(), 2_200_000);
        tx.report(crate::device::TxReport { code: crate::device::TxCode::Underflow, tick: None, channel: 0 });
        assert_eq!(underflow(&events).time, TimePoint::new(clock.domain, 5_999)); // FAILS ON BASE
        // After the clock ended its reports stay on it (RM-11: the root only before one exists).
        tx.end_clock(); tx.report(crate::device::TxReport { code: crate::device::TxCode::Underflow, tick: None, channel: 0 });
        assert_eq!(underflow(&events).time, TimePoint::new(clock.domain, 5_999));
```
**Site C — append** in `control.rs` `fn ur_21_a_burst_before_its_clock_s_origin_is_late`, directly after `assert_eq!(verdict.payload["target"], serde_json::to_value(target).unwrap(), "{verdict:?}");`:
```rust
        // RM-11 (#156): timed at the Authority's now (root tick 0) on the transmit clock, floored: (0 - 10 000 000) / 100 = -100 000.
        assert_eq!(core.now(), 0); assert_eq!(verdict.time, TimePoint::new(clock.domain, -100_000), "{verdict:?}"); // FAILS ON BASE
```
**Site D — append** in `replay/owner_tests.rs` `fn rp2b_s13_slow_upload_is_late_at_the_claim_and_the_policy_decides`, after its first
`assert_eq!(errors[0].payload["outcome"], json!("send_asap"));` (sketch: now 410 060 000, origin 0, n 200 → 2 050 300). **Site E** — the same lines,
`events` for `errors`, in `fn rp2b_k02_drains_that_keep_failing_tell_a_device_underflow` after `assert_eq!(payload_of(&events[0])["cause"], "device");`:
```rust
    // RM-11 (#156): timed at the Authority's now on the transmit clock, floored.
    let (clock, now) = (o.clocks[0], o.core.now());
    assert_eq!(errors[0].time, TimePoint::new(clock.domain, (now - clock.origin).div_euclid(clock.n)), "{errors:?}"); // FAILS ON BASE
```
**Site F — new test** in `rx.rs`, directly before `fn ur_17_a_missed_start_without_another_report_is_not_an_overflow`:
```rust
    #[test]
    fn rm_11_a_missed_start_after_a_published_block_is_timed_on_the_segment_s_clock() {
        // RM-11 (#156): once a block registered the segment's SampleClock, LATE_COMMAND is at now on it, floored (before: the root, ur_17_…_decision_s_now).
        let link = link(); let (core, _, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 2)); link.receive().expect("the first block arrived");
        time.advance_to(core.at(clock.instant(1_000) + 1)).unwrap(); rx.receive(RxRecv::LateCommand);
        let late: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0].time, TimePoint::new(clock.domain, 1_000), "{late:?}"); // FAILS ON BASE
    }
```
Append to `fn ur_17_the_missed_start_lead_is_measured_from_the_decision_s_now` after its last line (pins the root branch; passes on the base too):
`        assert_eq!(late[0].time, core.at(core.ticks(40_000_000)), "RM-11 (#156): no block yet, so the primary root: {late:?}");`

## 2. Parity (Mock ↔ UHD): `crates/ezsdr-acceptance/tests/parity.rs`, `fn rp_s2_parity_an_at_before_the_earliest_start_moves_to_it_or_is_dropped_by_the_same_rule`
Insert after `assert!((0..200).contains(&delta), …);` (sketch: Mock at its decision sample exactly; UHD 88 and 80 ticks before its decision, under a sample):
```rust
        // RM-11 (#156): each Provider's TIME_ERROR is timed on the booked stream's own SampleClock, at the sample at or before its decision's now.
        let (mt, ut) = (events_of(&ended.mock_events, ezsdr_radio::kinds::TIME_ERROR)[0].time, events_of(&ended.uhd_events, ezsdr_radio::kinds::TIME_ERROR)[0].time);
        assert_eq!((mt.domain(), ut.domain()), (booked.0.domain(), booked.1.domain()), "{outcome}: each TIME_ERROR is on its Provider's transmit SampleClock: {mt:?} {ut:?}"); // FAILS ON BASE (UHD)
        let sample = |clocks: &ClockRegistry, t: TimePoint| root_of(clocks, TimePoint::new(t.domain(), t.ticks_in(t.domain()).unwrap() + 1)) - root_of(clocks, t);
        let (md, ud) = (pair.t0 + ms(92), pair.uhd_t0 + ms(92) + delta);
        assert!(root_of(&pair.mock.clocks, mt) <= md && md - root_of(&pair.mock.clocks, mt) < sample(&pair.mock.clocks, mt), "{outcome}: the Mock's is the sample at or before its decision: {mt:?} {md}");
        assert!((root_of(&pair.uhd.clocks, ut) - ud).abs() < sample(&pair.uhd.clocks, ut), "{outcome}: the UHD Module's is within a sample of its decision: {ut:?} {ud}");
```
It reaches site C on a Replay radio (UHD decides at receipt). A, B, D, E, F have no parity case (Mock never emits B, E, F; A, D are UHD-only decisions).

## 3. Mutation rows (append to `plan/maintenance/tools/mutations.json`, pretty-printed like `I155-*`; every row `"crate": "ezsdr-radio-uhd", "test_bin": "lib"`)

| id | file | old → new (each `old` occurs once after `cargo fmt`) | filter |
|---|---|---|---|
| I156-1 | `src/provider/core.rs` | `.map_or(root, \|converted\| converted.floor())` → `.map_or(root, \|_\| root)` | `sc_25_the_underflow_event_carries_its_own_instant` |
| I156-2 | `src/provider/core.rs` | same old → `.map_or(root, \|converted\| match converted { ezsdr_kernel::time::Converted::Inexact { floor, .. } => TimePoint::new(floor.domain(), floor.ticks_in(floor.domain()).unwrap() + 1), exact => exact.floor() })` | `sc_25_the_underflow_event_carries_its_own_instant` |
| I156-3 | `src/provider/tx.rs` | `payload, self.core.event_time(self.sample_clock, self.core.now()));` → `payload, self.core.event_time(None, self.core.now()));` | `rm_11_a_late_drop_at_dispatch_is_timed_on_the_transmit_clock` |
| I156-4 | `src/provider/tx.rs` | `let time = self.core.event_time(self.sample_clock, report.tick` → `let time = self.core.event_time(self.clock.map(\|c\| c.domain), report.tick` | `sc_25_the_underflow_event_carries_its_own_instant` |
| I156-5 | `src/provider/tx.rs` | `report.tick.unwrap_or_else(\|\| self.core.now())` → `report.tick.unwrap_or(0)` | `sc_25_the_underflow_event_carries_its_own_instant` |
| I156-6 | `src/provider/control.rs` | `payload, self.core.event_time(Some(clock.domain), self.core.now()));` → `payload, self.core.event_time(None, self.core.now()));` | `ur_21_a_burst_before_its_clock_s_origin_is_late` |
| I156-7 | `src/provider/replay/tx.rs` | `payload, self.core.event_time(self.clock.map(\|c\| c.domain), self.core.now()));` → `payload, self.core.event_time(None, self.core.now()));` | `rp2b_s13_slow_upload_is_late_at_the_claim_and_the_policy_decides` |
| I156-8 | `src/provider/replay/tx.rs` | `let time = self.core.event_time(self.clock.map(\|c\| c.domain), at` → `let time = self.core.event_time(None, at` | `rp2b_k02_drains_that_keep_failing_tell_a_device_underflow` |
| I156-9 | `src/provider/rx.rs` | `self.core.event_time(stream.handle.is_none().then_some(stream.clock.domain), self.core.now())` → `self.core.event_time(None, self.core.now())` | `rm_11_a_missed_start_after_a_published_block_is_timed_on_the_segment_s_clock` |

JSON: `\|` is `|`; `file` = `crates/ezsdr-radio-uhd/` + path; `name` "#156 (RM-11): <what the mutant does>". F's root branch has no row (equivalent:
a conversion into an unregistered clock errs to the root). I156-3, -6…-9 are each site's base behaviour (caught per §1); run all nine with `remote_mutate.py`.
