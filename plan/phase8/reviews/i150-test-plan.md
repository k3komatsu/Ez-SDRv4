# #150 — test plan (AGENTS §9 step 2, 2026-12-15)

Brief: [i150-brief.md](i150-brief.md) (its design, sequences 1–11 and code sites). Tree `~/local_work/Ez-SDRv4-i150` at 74c4c9db. Nothing was run. `M` = `crates/ezsdr-mock-radio/tests/mock_radio.rs`, `P` = `crates/ezsdr-acceptance/tests/parity.rs`.
Observation is through the public surface only: `instance().sections` (`segments`, `record_bound`, `stats`), the clock registry's `sample_clock_records()`, and the links' accepted and refused blocks. No test-only accessor is needed. Counts are rows, never wall times (`mech:wall-clock-test-oracle`).

## 1. The shared rule (timeline)
| Seq | Test (`crates/ezsdr-radio/tests/timeline.rs`) | Assertion | Catches |
|---|---|---|---|
| 1, 2, 9 | new `rm_43_a_receive_segment_cut_at_sample_0_is_never_handed_back` | Receive line: one `Stop` at the origin, and separately an `End { abort: true }` with `delivered: Some(0)` after the origin; `prune` past both hands back no segment and `plan` is empty. Transmit line: a `Stop` at its origin; `prune` past it hands back the segment, cut at 0. | A plan that keeps a receive segment cut at 0 (J01 already); one that drops a transmit segment cut at 0 (I150-5) |

## 2. MockRadio (`M`): changed tests
| Seq | Test | Assertion (after) | Catches |
|---|---|---|---|
| 1 | `mr_27_an_abort_before_the_first_sample_keeps_its_row` → **`mr_27_an_abort_before_the_first_sample_has_no_row`** (`:5765`) | Precondition after `step(10_000_001)`: no block published, **no `rx` row yet**. After `stop(Abort)`: no `rx` row, `rx_stops_applied` 1, no clock for `mock/rx/s0`, `record_bound.omitted` `{}` | A row pushed at `rx_begin` (I150-1) or in `rx_settle`'s `None` branch (I150-3) |
| 2 | `…_keeps_its_row` → **`mr_27_a_provider_stop_at_exactly_the_origin_has_no_row`** (`:5784`) | `step(10_000_000)` then `stop(Orderly)`: no `rx` row, `rx_stops_applied` 1 | I150-1, I150-3 |
| 3 | `mr_25_a_receive_segment_cut_before_its_origin_ends_its_row_at_the_origin` → **`mr_25_a_receive_segment_cut_before_its_origin_ends_at_its_origin_with_no_row`** (`:4485`, its three cells) | No clock and no `rx` row in each cell | I150-1, I150-3 |
| 4 | `mr_29_a_restart_before_t0_leaves_the_rows_a_prune_free_line_wrote` → **`mr_29_a_restart_before_t0_has_only_the_restart_s_row`** (`:5799`) | `seen == [(Some(2), Some(10_000_000), None, Some(2.0e9))]` | The zero-sample row 0 comes back; the restart's `values` taken from the Run instead of its snapshot (I150-6) |
| 6 | `mr_19_an_abort_at_a_refused_first_block_ends_its_clock_at_the_origin` (`:3122-3129`, name kept) | In `check`, the clock still ends at the origin. The row assertion becomes "no `rx`/stream-0 row whose `origin` equals `record.origin`": case 1 then has no `rx` row at all, and case 2 keeps the first segment's row (block 0 was accepted) but has none for the successor | A row written at the refused first block (a push at publish instead of at accept) |
| 11 | `mock_channel.rs:920` `mr_34_a_restart_at_t0_takes_the_snapshot_in_its_row_and_in_the_channel_model` (name kept) | Add `rows[0]["sequence"]` non-null and the Mock's `stats.rx_stops_applied` == 1; the existing `rows.len() == 1`, 2 GHz and received-sample assertions stay | Matching without `by` in `rx_settle` (I150-7): the stream is stuck, so `rows.len() == 1` fails (0 rows) and `received` is empty |

## 3. MockRadio (`M`): new tests
| Seq | Test | Sequence and assertion | Catches |
|---|---|---|---|
| 5 | `mr_27_a_running_segment_has_its_row_from_its_first_accepted_block` | `ideal`, `arm_start(10_000_000)`. `step(11_999_000)`: no `rx` row (the first block ends at `v_after` = 11 999 001). `step(11_999_001)`: one row, origin 10 000 000, `ended_at` null. `stop(Orderly)`: `ended_at` at the cut (verify the boundary tick by running) | No push at the first accepted block (I150-2) |
| 6 | `mr_27_a_segment_whose_blocks_were_all_refused_has_its_row_at_its_cut` | `Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)))` (capacity 0 refuses every block, as in `mr_19_an_abort_at_a_refused_first_block_…` case 1), `arm_start(2_000_000_000)`, `step(2_005_000_000)`. Precondition: `stats.rx_blocks` 0, `rx_link_discarded_samples` > 0, no `rx` row. Then push `Stop` of `mock/rx/s0` and `step(2_010_000_000)`: one `rx` row, `ended_at` the Stop's cut instant (2.010 s at 1 Msps). Second cell, same up to the precondition, then `stop(Abort)`: no `rx` row, and the clock ends at the origin | No push in `rx_settle`'s `Some(cut)` branch (I150-4) |
| 8 | `rm_42_a_segment_with_no_sample_takes_no_row_of_the_bound` | `Harness::new("ideal", &[], &rows_n(1), &[], Some((BackPressure::DropOldest, 64)))`, `arm_start(10_000_000)`; push `rx_stop()`, `step(8_000_000)`; push `start_rx("mock/rx/s0", None)`, `step(8_500_000)`; `step(15_000_000)`; `stop(Orderly)`. Exactly one `rx:s0` row with a non-null `sequence`, and `record_bound.omitted` `{}` | A zero-sample segment that takes the bound's slot or a count in `omitted` |

Sequence 10 (a failed `start`): no new test. The rollback is deleted because `start` pushes no row. I150-1, a push at `rx_begin`, is the regression that would bring it back, and T1 kills it. Sequences 7 and 9 are pinned by the timeline test in §1 and by `mr_25_a_transmit_clock_ends_at_its_origin_on_a_stop_at_arm` (unchanged: the `tx` row ends at its origin).

## 4. Other test changes
Mock tests that read a running segment's row less than one block (2 000 samples = 2 ms at the default 1 Msps, `profile.rs:15`) after its origin must step one block further (VERIFIED for `:5755` and `:3127`; the rest INFERRED). Assertions stay as they are:
- `M:4692` `staging_harness`: `step(1_000_000)` → `step(2_000_000)`. This fixes the first reads at `:4725`, `:4746`, `:4766`, `:4792`, `:4809`. A following `step(2_000_000)` at the same instant is accepted (`advance_root` errors only when `target < now`).
- Restarts read while running: `M:4739` `step(4_000_000)` → `step(5_000_000)`; `:4754` same; `:4784` `step(8_000_000)` → `step(9_000_000)`; `:4879` `step(4_000_000)` → `step(5_000_000)`.
- `M:5755` (`mr_34_a_restart_whose_lead_spans_a_step_keeps_its_snapshot`, filter of I145-15): `step(10_002_000)` → `step(12_002_000)` (origin 10 001 000 plus one block). The precondition at `:5752` (`rows.len() == 1`) stays. Re-run I145-15 against it.
- After these, run the whole `ezsdr-mock-radio` suite and list any further test moved, with old and new step, in the report.
- `crates/ezsdr-mock-radio/tests/timeline.rs:575,653` (`rm_26_the_timeline_against_mockradio`): keep the `PrepareReport` that `mock.prepare(&fragment, ctx)` returns (`let report = …`). Set `initial` from `report.effective[radio.rx.c0.frequency_hz]` and `[radio.rx.c0.gain_db]`, which are `ezsdr_kernel::spec::Value` (`Scalar::Num`, not `serde_json::Value`), as f64 (`PrepareReport.effective`, `crates/ezsdr-kernel/src/plan.rs:77`, VERIFIED; that both keys are present is INFERRED, so fail loudly if not). Do not read `segment_rows.first()`. Drop the comment "A first segment a `Stop` cut with no sample has a row and no clock".
- `P` `vh_8_an_abort_after_a_discarded_restart_block_counts_the_device_loss_to_its_cut_alike` (`:1880`): the Mock's cut here is 0, so it has no row. Read the Mock's cut from `clock_end_samples(&pair.mock.records(), "the Mock")`, and assert that neither Provider has an `rx:s0` row when its cut is 0, and that each has one otherwise. `mock_segment_cut` stays for its other callers (cut > 0).
- `P` `vh_8_the_same_first_segments_and_omissions_at_n_2` (`:2319-2321`): delete the sentence excluding the abort case.
- `crates/ezsdr-radio-uhd/tests/fake.rs:9883-9884`: delete "(MockRadio writes one ending at the origin)".

## 5. Parity: the cases come back (`P`, new)
**`vh_8_a_segment_cut_at_sample_0_has_no_row_on_either_provider`**, one rig per cell. Cells (a) and (c) assert no `rx:s0` row on either Provider (via `segment_rows`); every cell asserts `omitted` `{}` on both. `start_rx` below is `Action::Command { target: Target::Resource { resource: radio, path: "rx/s0" }, verb: start_rx, params: empty, at: None }`.
- (a) `let mut pair = Started::booted(selector(&["0:A:ubx:0"], &["0:A:ubx:0"]), &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))], &["rx0"], FakeConfig::default(), BTreeMap::new(), &[]);` then `pair.stop_both("rx/s0"); pair.mock.step(pair.t0 - ms(100)); pair.take_uhd_actions();` (both book the `Stop` before T0). Orderly sub-cell: `let (mock, uhd) = pair.finish(10);`. Abort sub-cell (a fresh rig, same set-up): `pair.to(10); let mock = pair.mock.finish_abort_in_place(); let uhd = pair.uhd.finish_abort_in_place();`. Sequence 3.
- (b) As (a), but push `start_rx` to both (`pair.mock.push(…)`, `pair.uhd.push(…)`) right after `stop_both` and before `pair.mock.step(pair.t0 - ms(100)); pair.take_uhd_actions();`, then `let (mock, uhd) = pair.finish(40);`. The rig is `x3xx`, so the restart begins at T0 + one receive call + 3 ms + 10 ms (about 15 ms at 1 Msps, brief sequence 4). Each Provider has exactly one `rx:s0` row with a non-null `sequence`, and their origins from each T0 are equal. Sequence 4.
- (c) `Started::booted(selector, &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))], &["rx0"], FakeConfig { rx_packet: Some(50_000), ..FakeConfig::default() }, BTreeMap::new(), &[])`. The UHD's first block then lands about 50 ms after the origin, and the Mock's after 2 ms. `run_to_us(500)`, then `finish_abort_in_place` on both. Preconditions: neither link accepted or refused a block, and `pair.uhd.device.calls().iter().any(|call| call.starts_with("rx_start"))` (`UhdRig.device`, `parity.rs:443`). Sequence 1.
Sequence 2 (stop at exactly the origin) is Mock-only (§2). The UHD rig cannot place `Provider::stop` at an exact device tick (INFERRED), and its side is the timeline rule (§1).
Catches: any Mock write of a zero-sample row, and a UHD regression that starts writing one.

## 6. Mutation rows (`plan/maintenance/tools/mutations.json`)
New. Each anchor is the smallest uniquely matching text of the implemented code; `crate`/`test_bin`/`filter` as below.
| Id | Rule condition mutated | Killed by |
|---|---|---|
| I150-1 | the row is pushed in `rx_begin` (today's behaviour) instead of held | `mr_27_an_abort_before_the_first_sample_has_no_row` (mock-radio, `mock_radio`) |
| I150-2 | the push at the first accepted block deleted | `mr_27_a_running_segment_has_its_row_from_its_first_accepted_block` |
| I150-3 | the held row pushed (ended at the origin) in `rx_settle`'s `None` branch | `mr_27_a_provider_stop_at_exactly_the_origin_has_no_row` |
| I150-4 | the push in `rx_settle`'s `Some(cut)` branch deleted | `mr_27_a_segment_whose_blocks_were_all_refused_has_its_row_at_its_cut` |
| I150-5 | `timeline.rs:502` `(cut > 0 \|\| stream.direction != Direction::Rx)` → `cut > 0` | `rm_43_a_receive_segment_cut_at_sample_0_is_never_handed_back` (ezsdr-radio, `timeline`) |
| I150-6 | the held row's `values` built with sequence `None` (the Run's configuration) | `mr_29_a_restart_before_t0_has_only_the_restart_s_row` |
| I150-7 | `rx_settle`'s `by` filter removed (match by origin and configuration only) | `mr_34_a_restart_at_t0_takes_the_snapshot_in_its_row_and_in_the_channel_model` (mock-radio, `mock_channel`) |
| I150-8 | the `.take()` replaced by a clone, so a held row is pushed again at each accepted block | `rm_42_a_segment_with_no_sample_takes_no_row_of_the_bound` (with N = 1, a second push of the restart's row counts in `omitted`; it dies only because the push is never gated on `rx.row.is_none()`) |

Retire, because their code is deleted: **N113-1** (`end_layout_segment` in the `None` branch), **I145-24** and **I145-25** (`origin_row`; I150-7 takes over I145-24's test). The `by` filters in `rx_cut` and `rx_runs` get no row: in the tests above `rx_settle` at the step's end settles the segment either way (INFERRED equivalent there). Re-anchor them if their text moves, keeping their filters: P154, P172 (row build and end), N55A-26 (the `push_row("segments", …)` line), I145-18 (`let Some(row) = row else { return };`), N55A-68, N55A-69 (`rx_settle` branches), N108-99 (filter `mr_19_an_abort_at_a_refused_first_block_ends_its_clock_at_the_origin`, name kept). `rules.py --base 74c4c9db` must match every anchor exactly once after `cargo fmt --all`. The orchestrator runs `remote_mutate.py` (I150 and every re-anchored row) and later the full list.

## 7. Done when
All of `ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-acceptance` (parity) and `ezsdr-radio-uhd` (fake) tests pass, and `ezsdr-server`'s `ea_07_a_mock_with_two_devices_runs_a_session` (`protocol.rs:2748`, row order across streams). Verify by running: the boundary ticks in §3, the parity rigs in §5 (the UHD's restart origin in (b)), and that I145-15 still kills after `:5755` moves. `rules.py` shows 0 problems. Every row in §6 kills, with its named test failing at the stated assertion.
