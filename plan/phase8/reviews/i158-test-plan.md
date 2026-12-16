# #158 test plan — the cancelled head holds the device link until its tombstone's instant

Brief: [i158-brief.md](i158-brief.md). All tests in `crates/ezsdr-radio-uhd/src/provider/replay/owner_tests.rs`, appended after `rp2b_s07p_…`; manual clock (`own(small(380_000_000), …)`), single test thread, owners driven by `o.owners[k].pass()`. Run: `cargo test -p ezsdr-radio-uhd --lib rp2b_s07` with `CARGO_TARGET_DIR` outside the tree.
Every rig below was run by the planner in a /tmp copy: S1–S5 fail on `dd9810bb` at the `first >= freed` assert of `assert_b_at_freed`, and pass with the brief's fix; S7–S9 pass on both (guards); all 240 `provider::replay` tests, `parity rp_` (11) and `fake replay` (38) pass with the fix after the two edits under "Existing tests".

## Observation (why it reaches the code)

B is stream 1's booking, begun (phase `Uploading`) and behind A in device 0's link queue. B's owner calls `replay_record port=1` in the first pass where `Admission::is_head` lets it send, so the device tick of that log line is the instant the link was passed on. Read the spy's log with `starts_with("replay_record port=1")`: **`Own::lines` matches the first word only and would never match**. `freed` is A's tombstone, `lock(&o.core.streams).replay.freed_at(0, a)` (A = `uploads_of(0)[0].order`), read right after the Stop (S1, S2, S5) or after A's refusal (S3, S4): no booking is admitted in between, so it is not pruned.

## Helpers (add once, exactly)

```rust
/// #158: the device tick of stream 1's first `replay_record port=1`, passing only stream 1's owner, the clock 50 us on after each pass (`Own::lines` matches the first word only).
fn s07_b_first_record(o: &mut Own) -> i64 {
    let records = |o: &Own| o.spy.log().iter().filter(|line| line.starts_with("replay_record port=1")).count();
    for _ in 0..200 {
        let before = records(o);
        o.owners[1].pass();
        if records(o) > before {
            return o.dev();
        }
        o.advance_ns(50_000);
    }
    panic!("B never began its record: {:?}", o.spy.log());
}
/// #158: A (stream 0) and B (stream 1) booked, B begun and waiting behind A on the device link; returns A's order.
fn s07_a_then_b(config: FakeConfig) -> (Own, u64) {
    let mut o = own(config, &[1, 1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, 1_000, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    o.owners[1].pass();
    assert_eq!(o.phase(1), Phase::Uploading, "B is begun");
    let a = lock(&o.core.streams).replay.uploads_of(0)[0].order;
    (o, a)
}
/// #158: B's first record is at the first 50 us step at or after `freed`, not before it and not a step later.
fn assert_b_at_freed(o: &mut Own, freed: i64, what: &str) {
    let first = s07_b_first_record(o);
    assert!(first >= freed, "{what}: B began at {first}, before the link was freed at {freed}");
    assert!(first < freed + o.core.ticks(50_000), "{what}: B began at {first}, later than one step after {freed}");
}
```

## Tests (each `let (mut o, a) = s07_a_then_b(small(380_000_000));` unless stated)

| Test | Path | Rig after `s07_a_then_b` | Asserts (the failing one today in bold) |
|---|---|---|---|
| `rp2b_s07q_a_drain_that_ends_early_still_holds_the_link_until_the_rule_frees_it` | 1 | copy `rp2b_s07l`'s send loop (`owners[0].pass(); advance_ns(100_000)` until one more `replay_send` line); `o.stop(3, 0)`; read `freed`; `o.owners[0].pass()` | `phase(0) == Idle`; `o.dev() < freed` (A's owner did not wait); **`assert_b_at_freed(&mut o, freed, "early drain")`** |
| `rp2b_s07r_a_cancel_before_any_record_holds_the_link_until_the_rule_frees_it` | 2 | `o.owners[0].pass()` once (begin only); assert `phase(0) == Uploading` and exactly 1 log line starting `replay_record port=0` (arm's); `o.stop(3, 0)`; read `freed`; `o.owners[0].pass()` | `phase(0) == Idle`; **`assert_b_at_freed`** |
| `rp2b_s07s_a_send_that_may_have_reached_the_device_holds_the_link_until_the_rule_frees_it` | 3 | `o.spy.fail_after("replay_send", 0)`; `o.owners[0].pass()` (begin; assert `Uploading`); then up to 8× { `owners[0].pass()`; break if `Idle`; `advance_ns(100_000)` }; read `freed`; end with `let _ = o.fake.take_replay_unconfirmed();` | `phase(0) == Idle`; `ports()[0].state == Unusable` (proves the `set_unclear` path); `freed > o.dev()`; **`assert_b_at_freed`** |
| `rp2b_s07t_an_upload_refused_after_it_landed_holds_the_link_until_the_rule_frees_it` | 4 | copy `rp2b_u06c`: `o.spy.short_fullness(4)`; 4× `owners[0].pass()`; `on_call("replay_fullness", …)` hook doing `spy.short_fullness(0); spy.fail_after("time_now", 0);` (**`fail_after`, not `fail_always`**, or B's own time read fails); `owners[0].pass()`; read `freed` | `phase(0) == Idle`; `ports()[0].state == PortState::Idle` (landed: plain restart); `freed > o.dev()`; **`assert_b_at_freed`** |
| `rp2b_s07u_a_booking_cancelled_before_its_owner_began_it_holds_the_link_until_the_rule_frees_it` | 6 | stream 0's owner is never passed before the Stop (A stays in the list, head of the queue since admission); `o.owners[1].pass()`; assert no `replay_record port=1` line; `o.stop(3, 0)`; read `freed`; `o.owners[0].pass()` | `phase(0) == Idle`; **`assert_b_at_freed`** |
| `rp2b_s07v_a_cancel_of_an_uploaded_booking_does_not_pause_the_next_upload` | head only | own rig: `own(small(380_000_000), &[1, 1], &[LEN, 200_000])`; book A `(1, 0, LEN, ahead(&o, 0, 30_000))`; loop ≤ 60× `owners[0].pass(); advance_ns(100_000)` until `Held`; `a = uploads_of(0)[0].order`; book B `(2, 1, 200_000, ahead(&o, 1, 30_000))`; pass `owners[1]` ≤ 20× until one `replay_send port=1` line; `o.stop(3, 0)`; `owners[0].pass()`; `owners[1].pass()` with no clock advance | `freed_at(0, a).is_some_and(\|at\| at > o.core.now())` (the rig reaches a live tombstone); `phase(0) == Idle`; `replay_send port=1` count is 2 (B's next chunk at once) |
| `rp2b_s07w_a_loss_during_the_hold_ends_the_waiting_upload_at_once` | loss | `owners[0].pass()`; `o.stop(3, 0)`; read `freed`; `owners[0].pass()`; `lose(&o)`; `before = o.dev()`; `owners[1].pass()` | `phase(1) == Phase::Lost`; `o.dev() == before`; `o.dev() < freed`; no `replay_record port=1` line |
| `rp2b_s07x_a_provider_stop_during_the_hold_is_not_delayed` | stop | as S8 up to A's second pass; `before = o.dev()`; `hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap())`; `lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 1)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop)` (as at line ~1840); `o.owners.remove(1).shutdown()` | `o.dev() - before < hold`; `before < freed` |
| `rp2b_s07y_the_hold_ends_exactly_at_the_tombstone_instant` | boundary | `b = uploads_of(0)[1].order`; `owners[0].pass()`; `o.stop(3, 0)`; read `freed`; `owners[0].pass()`; then under one `lock(&o.core.streams)` | `!in_link(0, a)`; `!is_head(0, b, freed - 1)`; `is_head(0, b, freed)` (uses the new signature: write it after the fix; its failing-first proof is I158-7/8) |

Write S1–S5 first and quote each failing on the old code at the `first >= freed` line. S7–S9 pass on the old code. S7 is shown failing under I158-3. S9 (and S1's `o.dev() < freed`) is shown failing, after the fix, by adding `self.core.device.host().sleep(Wall::from_millis(3));` as the first line of `restart_ports` in a /tmp copy: B's ProviderStop cancel goes through `restart_ports`, so a blocking wait there shows in the elapsed check. S8 is a guard with no killing mutant in this diff (a lost owner never reaches `upload()`); keep it short. Path 5 and `refuse_unstarted` end in the same `Admission::done` as S1/S5; no separate test. No reference model: one predicate and one instant, every sequence above has its own rig.

## Existing tests (edit exactly these)

- `watch_head` (~line 728): read `let now = super::call::ReplayCall::new(&core, 0).now().unwrap();` first, then `if lock(&core.streams).replay.is_head(0, order, now) { lock(&seen).get_or_insert(now); }` (device time: the authority does not move inside a pass).
- `is_head(0, b)` in `rp2b_s07l` → `is_head(0, b, o.core.now())`; the two `is_head(0, 0)` near lines 4473 and 4488 → `is_head(0, 0, i64::MAX)`.
- `rp2b_s07j`: the trailing `for _ in 0..8 {` (after the `while o.dev() < until …` loop) → `for _ in 0..40 {`: the next booking on the same port now waits out the refused head's hold (2.76 ms at the rig's terms) before it uploads.
- UR-28b `*Test:*` line in `design/18-uhd-radio.md`: add the nine names above.

## Mutation rows (`plan/maintenance/tools/mutations.json`; all `"crate": "ezsdr-radio-uhd", "test_bin": "lib"`; each checked killed in the planner's /tmp copy)

| id | file | old → new | filter |
|---|---|---|---|
| I158-1 | `provider/replay/block.rs` | `self.held_until = Some(self.held_until.map_or(at, \|prev\| prev.max(at)));` → `let _ = at;` | `rp2b_s07q` |
| I158-2 | `provider/replay/block.rs` | `self.pending.first() == Some(&order) && self.held_until.is_none_or(\|at\| now >= at)` → `self.pending.first() == Some(&order)` | `rp2b_s07r` |
| I158-3 | `provider/replay/block.rs` | `freed.filter(\|_\| self.pending.first() == Some(&order))` → `freed` | `rp2b_s07v` |
| I158-4 | `provider/replay/tx.rs` | `replay.is_head(self.device, active.order, self.core.now())` → `replay.is_head(self.device, active.order, self.core.now() + self.core.ticks(100_000))` | `rp2b_s07q` |
| I158-5 | `provider/replay.rs` | `let freed = self.freed_at(device, order);` → `let freed: Option<i64> = None;` | `rp2b_s07u` |
| I158-6 | `provider/replay/tx.rs` | `streams.replay.done(self.device, active.order);\n        Some(active)` → `Some(active)` | `rp2b_s07m` |
| I158-7 | `provider/replay/block.rs` | `is_none_or(\|at\| now >= at)` → `is_none_or(\|at\| now > at)` | `rp2b_s07y` |
| I158-8 | `provider/replay/block.rs` | `is_none_or(\|at\| now >= at)` → `is_none_or(\|at\| now >= at - 1)` | `rp2b_s07y` |
| I158-9 | `provider/replay/block.rs` | `prev.max(at)` → `at` | `rp2b_s07z` |

Rows whose anchors this change moves or deletes: **RP2B-109** old → `self.pending.first() == Some(&order) && self.held_until`, new → `self.pending.contains(&order) && self.held_until` (the bare anchor now matches twice; killed by `rp2b_s13c`, checked). **RP2B-138** old → I158-6's old, new → `Some(active)`, filter unchanged `rp2b_s07a` (checked killed). **RP2B-272** old → `self.land_input(port, active.cursor[i] * 4)` (checked killed). **RP2B-294** and **RP2B-301**: remove (their lines are deleted; I158-1/2 and I158-6 take their place). Then `rules.py` must match every anchor once, after `cargo fmt --all`, and `remote_mutate.py` runs the I158 rows (chmod 644 first).

Amendment (plan review M1, 2026-12-16): cancels are stamped in Stop order but `LinkQueue::done` runs in owner wake-up order, so `held_until` keeps the later of the two instants (`max`); `rp2b_s07z_an_earlier_tombstone_never_shortens_the_hold` drives the two-stream sequence (Stop stream 1, then stream 0 within the hold; A's owner passes before B's) and fails with `Some(at)`; row I158-9.
