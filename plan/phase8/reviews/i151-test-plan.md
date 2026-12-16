# #151 test plan — first N joined named, the rest counted (UR-28, UR-30) (2026-12-16)

Brief: `i151-brief.md`. Every test below was run against the base (`0c8d1880`, failing as stated) and against the patch at `~/.cache/ezsdr-fixes/i151/verified-sketch.patch` (passing). The patch contains these tests verbatim: copy them from it.

## Unit rig (append to `crates/ezsdr-radio-uhd/src/provider/tx/tests/mt3.rs`, which already has `unit`, `report`, `told`)
```rust
fn joined_unit(channels: u32, n: usize, joins: i64) -> (Tx, Clock, Arc<EventCollector>, Arc<Core>) {
    let (mut tx, clock, events, _to_tx, core) = unit(channels);
    *lock(&core.rec) = crate::provider::core::Records::with_limit(n);
    tx.remember_burst(TimePoint::new(clock.domain, 10_000));
    for j in 1..=joins { tx.join_burst(TimePoint::new(clock.domain, 10_000 + 1_000 * j)); }
    (tx, clock, events, core)
}
fn unnamed_stat(core: &Core) -> i64 { lock(&core.rec).stats.get("tx_late_unnamed").copied().expect("tx_late_unnamed is in stats from the start") }
```
The tests use only `joined.len()` and `stats`, never the new fields, so they compile on the base and fail at an assertion.

| Test | Sequence (brief §) | Assertion | Fails today at |
|---|---|---|---|
| `i151_a_late_device_burst_names_its_head_and_the_first_n_joined_and_counts_the_rest` | 2, 6: `joined_unit(2, 2, 5)`, TimeError ch0 @10 500, then ch1 @10 600 | stat 0 at start; `joined.len()==[2]`; `told == [(10_000,500_000),(11_000,500_000),(12_000,500_000)]`; stat 3; ch1 tells nothing, stat still 3; `unacked` empty | `unnamed_stat` expect (key absent) |
| `i151_up_to_n_joins_are_named_and_one_more_is_counted` | 1, 2: N=2, joins 0/1/2/3 → named 1/2/3/3, stat 0/0/0/1 | `told(..).len()`, stat per row | the key expect; with only the key added: joins 3 names 4 |
| `i151_a_device_burst_that_underflowed_or_was_acknowledged_counts_nothing` | 4, 7: N=2, 5 joins, `Underflow` or `BurstAck` @20 000 then TimeError @20 100 | nothing told, stat 0, `unacked` empty | the key expect |
| `i151_each_device_burst_keeps_its_own_n` | 3, 5: N=1, burst@10 000 + 3 joins, burst@50 000 + 2 joins (no ACK: the first ACK lost), TimeError @60 000 | `joined.len()==[1,1]`; told ticks `[10_000,11_000,50_000,51_000]`; stat 3 | `left [3,2] right [1,1]` |
| `i151_an_on_time_chain_keeps_at_most_n_entries` (memory bound) | 3: `joined_unit(1, 1, 100_000)`; then `unit(1)` (rig default N = 1 000) + 1 001 joins | `joined.len()==[1]`; `==[1_000]` at the default | `left [100000] right [1]` |

## FakeDevice (end to end: binding → Core → uhd-tx → Manifest), `crates/ezsdr-radio-uhd/tests/fake.rs`
- Split `tx_session_on` (`:2941`) into a wrapper over a new `tx_session_on_with(device, selector: Json)` that passes `selector` to `profile(&dir, selector, json!({}), true)`, as `tx_session_with` does (`:2925`).
- `i151_a_late_device_burst_past_n_joined_names_the_first_n_and_counts_the_rest`: copy `ur_28_two_joined_bursts_a_late_report_reaches_are_both_told` (`:4580`). Use `tx_session_on_with(device.clone(), json!({ "record_rows_per_kind": 1 }))`. Add `c = a + 4_000` and a third `send_at(.., Some(c), &tone(1_000))` after B's. Assert one timed `sob=true` send and `handed == 4_999`. Assert `late` targets `== [a, b]` (today `[a, b, c]`: fails here). Assert `section_unchecked(&manifest, "stats")["tx_late_unnamed"] == 1`. It must be `section_unchecked`: `section` panics because N=1 leaves `bursts.s0: 2` out (`tests/common/mod.rs:788`). Do not compare against `bursts(&manifest)`, which N=1 bounds.
- Presence at 0: in `ur_30_the_sections_are_written` (`:4777`), add `"tx_late_unnamed"` to the list asserted `== 0` (today `Null`: fails here).
- Mock: no test. Mock emits no `late_at_device`, and no parity test compares `stats` keys (brief, MockRadio parity).

## Snapshots that change (mechanical, the new key at 0)
The `stats` snapshots in `src/provider/tx/tests/e2b.rs` (16 lines, JSON) and `e3.rs` (41 lines, `key=value`) list every key. Insert the key in sorted order after `tx_gap_samples`: `sed -i -E 's/("tx_gap_samples":[0-9-]+,)/\1"tx_late_unnamed":0,/g' e2b.rs` and `sed -i -E 's/(tx_gap_samples=[0-9-]+ )(tx_resumes=)/\1tx_late_unnamed=0 \2/g' e3.rs`. Without this, every `e2b_c*` and `e3_c*` test fails.

## Existing tests that must stay green unchanged
`mt3_a_late_device_burst_names_every_kernel_burst_joined_into_it`, `mt3_the_fake_drops_a_late_joined_device_burst_whole_and_both_bursts_are_named`, `mt3_a_joined_burst_whose_first_send_failed_is_still_named`, `mt3d_a_switch_that_joins_a_resumed_part_is_named_with_it`, `ur_28_two_joined_bursts_a_late_report_reaches_are_both_told`. All run at N = 1 000 with ≤ 2 joins. Run the whole `cargo test -p ezsdr-radio-uhd` (passed with the sketch).

## Mutation rows (`plan/maintenance/tools/mutations.json`, crate `ezsdr-radio-uhd`; each `old` matches once, checked on the sketch)
| id | file | old → new | test_bin / filter |
|---|---|---|---|
| I151-1 | `src/provider/tx.rs` | `            if pending.joined.len() < limit {` → `            if true {` (no cap) | lib / `i151_an_on_time_chain_keeps_at_most_n_entries` |
| I151-2 | same | `pending.joined.len() < limit` → `pending.joined.len() <= limit` (N+1 kept) | lib / `i151_up_to_n_joins_are_named_and_one_more_is_counted` |
| I151-3 | same | `                pending.unnamed += 1;` → `                pending.unnamed += 0;` | lib / `i151_a_late_device_burst_names_its_head_and_the_first_n_joined_and_counts_the_rest` |
| I151-4 | same | `self.core.stat("tx_late_unnamed", reached.unnamed);` → `self.core.stat("tx_late_unnamed", 0);` | lib / `i151_each_device_burst_keeps_its_own_n` |
| I151-5 | same | `let limit = lock(&self.core.rec).rows_per_kind;` → `let limit = 1_000;` (N not read) | lib / `i151_up_to_n_joins_are_named_and_one_more_is_counted` |
| I151-6 | `src/provider/core/records.rs` | `            "tx_late_unnamed",\n` → `` (not present from the start) | fake / `ur_30_the_sections_are_written` |
| I151-7 | same | `            rows_per_kind,\n        }` → `            rows_per_kind: DEFAULT_RECORD_ROWS,\n        }` (binding's N lost) | fake / `i151_a_late_device_burst_past_n_joined_names_the_first_n_and_counts_the_rest` |

Names follow the I153 rows: `"#151 (UR-28): …"`. After `cargo fmt --all`, `rules.py` must still match each anchor exactly once. Run them through `remote_mutate.py` only.
