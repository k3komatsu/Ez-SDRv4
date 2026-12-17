# #162 test plan — every Replay booking adds the 2 ms preparation term

Brief: [i162-brief.md](i162-brief.md) (revision 3). Every clock is manual: the Mock is stepped, the UHD admission rig runs on a `ManualTimeAuthority`, and the parity pair runs on `ClockMode::Manual` (`parity.rs:496`). No wall-clock oracle (`mech:wall-clock-test-oracle`). Build output goes outside the tree (`.cargo/config.toml`) and test temp files on `/tmp`.
Write the new tests first and show each failing on `fc117ec3` plus the type changes only (`prepare` fields present, the term not yet added) at the assert named in bold, then add the term.

**Prototype.** A `/tmp` copy of `fc117ec3` with the brief's rule and every test below. The diff is outside the tree at `~/.cache/ezsdr-fixes/i162/proto.diff`. Results:
- `cargo test --workspace --no-fail-fast` was run before the existing tests were updated. Every failure was either one of the tests listed below or a test that cannot run in a `/tmp` copy without `plan/` and `python/` (`h4_load_self_test…`, `t200_bare_uhd…`, `v58_10_…`); those three are unrelated and pass in the tree.
- With the updates below, `ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-radio-uhd` and `ezsdr-acceptance` pass.

All literals were hand-computed and confirmed there.

## New tests

### Shared rule — `crates/ezsdr-radio/tests/replay.rs` (`grid()`: 1 MS/s on a 1 GHz root, ns = ticks; 10 GbE; len 1000, one port: upload 10 094 737, lead 5 000 000)

| Test | Assertion | Catches |
|---|---|---|
| `rp_17a_every_booking_is_ready_the_preparation_term_after_its_receipt` | `replay_terms(10).tx_prepare_ns` and `replay_terms(1).tx_prepare_ns` are both 2 000 000. `booking_floor(…, 1, decided, stop, link, Ok, …)` gives `(floor.floor, floor.k, ready, upload_ticks, prepare_ticks)`:<br>`(0, None, None)` → **`(17_094_737, 17_095, 2_000_000, 10_094_737, 2_000_000)`**<br>`(0, Some(3_000_000), None)` → `(20_094_737, 20_095, 5_000_000, …)`<br>`(0, None, Some(1_000_000))` → `(17_094_737, …)` (a link free before `ready` adds nothing)<br>`(0, None, Some(20_000_000))` → `(35_094_737, 35_095, 2_000_000, …)` (the link wait hides the term)<br>A `ticks` that fails on exactly 2 000 000 gives `Err(FloorRefusal::Ticks("convert"))` | the term missing or wrong, on the link, only in `ready` or only in `floor`; `prepare_ticks` not returned; a conversion error swallowed |
| `rp_17c_the_earliest_start_matches_a_reference_model` (differential) | 5 000 cases from an inline xorshift (`x ^= x << 13; x ^= x >> 7; x ^= x << 17`, seed `0x9E37_79B9_7F4A_7C15`, `next(b) = x % b`): `decided ∈ [0, 5·10⁷)`; `stop` and `link` each `None` (`next(2) == 0`) or in `[0, 6·10⁷)` / `[0, 8·10⁷)`. The reference, in the test: `ready = max(instant(at_or_after(decided)), stop) + 2_000_000`, `floor = max(ready, link) + 10_094_737 + 5_000_000`. Assert `(floor.floor, floor.k, ready, upload_ticks) == (floor, at_or_after(floor), ready, 10_094_737)`, and `Some(f.floor) == start_floor(decided, Some(ready), link, 5_000_000, 10_094_737, …)` | any divergence of the composition |
| `rp_17d_a_cancel_inside_the_preparation_holds_the_link_to_its_end` | Uploads `{order 1, ready 5_000, dur 1_000, prepare 2_000}` and `{order 2, ready 0, dur 100, prepare 0}`, hold 300. Cancel order 1 at `now` → `link_schedule == [(1, freed), (2, freed + 100)]` for `(now, freed)`:<br>`(4_000, **5_000**)`, `(3_000, 5_000)`, `(1_000, 3_000)`, `(4_900, 5_200)`, `(5_500, 5_800)`<br>Alone, cancelled at 5_900 → `[(1, 6_000)]` (never past its end). With `prepare: 0`, cancelled at 4_000 → `[(1, 4_300)]` (today's rule) | Neon scenario 1: the link freed before the preparation's end; the Stop bound held (`ready` instead of `now + prepare`); `ready` dropped from the `min` |

### MockRadio — `crates/ezsdr-mock-radio/tests/mock_channel/replay.rs`

`mr_17_c6_a_cancel_inside_the_preparation_holds_the_link_to_its_end`:
- Rig: `rig_at(10, false, true, &[("radio.tx.c1.stream", eq(1))], &[], 1e9)`.
- Steps:
  - R0 `repeat(0, 1_000, 20_000, Drop)`, `step(T0)`;
  - `stop(0, T0 + 30 ms)` (radiates; bound 114.752 ms);
  - `step(T0 + 31 ms)`; A `repeat(0, 1_000, 600_000, Drop)` and B `repeat(1, 1_000, 600_000, Drop)`, `step(T0 + 31 ms)`. A is ready at 116.752 ms; B queues behind it;
  - `stop(0, T0 + 115.5 ms)` (cancels A inside its preparation), `step(T0 + 116 ms)`: no error, no refusal;
  - C `repeat(0, 1_000, at, Drop)`, `step(T0 + 116 ms)`.
- Asserts: at 141 942 on time; **at 141 941 one `TIME_ERROR`, late by 474**. The link is held to 116.752 ms, B ends at 126 846 737, and C's floor is `126 846 737 + 15 094 737 = 141 941 474`. Without the hold B ends at 126 284 590 and 141 941 would be on time.
- Catches: Neon scenario 1 on the Mock (I162-8, I162-10).

### UHD Module — `crates/ezsdr-radio-uhd/src/provider/replay/admission_tests.rs`

`rp2b_c14_a_cancel_inside_the_preparation_frees_the_link_at_its_end`:
- `super::Admission::default()`.
- `admit(0, 0, 0, 100_000, &BookingFloor { floor: StartFloor { floor: 20_000, k: 20 }, ready: 2_000, upload_ticks: 10_000, prepare_ticks: 2_000 }, 0)`.
- `stop(0, 1_000, 5_000, 300, |k| k)` returns `false` (cancelled).
- **`freed_at(0, 0) == Some(2_000)`**, not `1_000 + 300`.
- Catches: `admit` dropping the term from the declared upload (I162-11).

### Parity — `crates/ezsdr-acceptance/tests/parity.rs`

`rp_c1_parity_every_booking_adds_the_preparation_term_alike`:
- Rig: as `rp_s2` (1 GbE, 1 000-sample ramp, decided at 92 ms; the UHD offset `delta` from its first Stop's receipt).
- For `(at_ms, policy)` in `[(113, SEND_ASAP), (113, DROP), (115, DROP)]`: `rsubmit(.., 331, 91, |pair| vec![repeat_booking(pair, &wave, at_ms, policy)])`, Stop at 159, end at 400.
- At 113 ms, which lies between the floor without the term (~112.38 ms) and with it (~114.38 ms):
  - one `TIME_ERROR` with that outcome on both;
  - `replay_floor(.., 1).prepare_ticks == 400_000` on both (2 ms at 200 MHz);
  - **`late_by_ns == (floor.floor − root_of(at)) * 5` on each Provider's own decision tick**, and the two differ by at most 1 000;
  - SendAsap: both records start at their oracle `k`.
- At 115 ms: no `TIME_ERROR` on either, one record each, starting at its `at`.
- Catches: a Provider without the term, or with another amount (I162-12).
- The exact on-time/late boundary at the root tick is pinned per Provider: `mr_17_s1_a_replay_repeat_at_its_earliest_start_is_on_time` (Mock) and `rp2b_s01_s02_the_floor_is_the_earliest_start` (UHD admission, exact receipt). The UHD receipt's offset is known only after a parity run (as `rp_s2`).

### Capabilities and envelope (extend)

| Test | Change |
|---|---|
| `rm_04_the_key_table_is_exactly_the_declared_one` (`radio_model.rs:131`) | the row `("radio.perf.tx_prepare_ns", int, false, reject, none)` after `tx_upload_fixed_ns` |
| `rm_01_register_twice_is_refused` (`radio_model.rs:100`) | the `radio` vocabulary has 36 keys (was 35) |
| `rm_20_schema_freeze` | passes after the regeneration |
| `rm_29_a_replay_description_declares_its_share_and_values` (`channels.rs:1282-1329`) | `REPLAY_KEYS: [&str; 5]` gains `"radio.perf.tx_prepare_ns"` after `tx_upload_fixed_ns`, with value 2 000 000 in the zip; the envelope JSON gains `"tx_prepare_ns": 2_000_000`; the 1 GbE case asserts `radio.perf.tx_prepare_ns == 2_000_000` |
| `rm_35_a_replay_record_covers_the_replay_keys_exactly` and `rm_35_a_replay_description_is_compared_with_its_own_share` (`measurement.rs:491-540`) | `REPLAY_ROWS: [(&str, f64); 5]` gains `("radio.perf.tx_prepare_ns", 2_000_000.0)`; the bound loop gains `("radio.perf.tx_prepare_ns", 2_000_001.0, "below measured")`; "four rows" → "five rows" in the comments |
| `rm_35_rule_labels_match_the_declared_comparison_classes` | `("radio.perf.tx_prepare_ns", measurement::Rule::LowerBound)` |
| `src/measurement.rs:705` in-file test | the name list gains `"radio.perf.tx_prepare_ns"` |
| `mr_03_a_replay_radio_declares_its_terms_in_the_capabilities_and_the_envelope` | `("radio.perf.tx_prepare_ns", 2_000_000)` in both link loops; the envelope JSON gains `"tx_prepare_ns": 2_000_000`; its doc: "the four terms" → "the five terms" |
| `mock_radio.rs:736` list | add the name (present iff Replay) |
| `rp_s1_parity_a_repeat_at_an_at_the_upload_allows_starts_there_and_a_stop_ends_it` | `envelope(&ended.uhd, "uhd")["tx_prepare_ns"] == json!(2_000_000)`; both instances' `tree.capabilities["radio.perf.tx_prepare_ns"] == One(Int(2_000_000))` |

## Existing tests that change (30 test functions, plus the declaration tests above)

All but one shift because every Replay floor is 2 ms later: 2 000 samples at 1 MS/s, 400 000 ticks at a 200 MHz root. The exception, `mr_16_a_refused_replay_repeat…`, has to move its step, because the larger term no longer fits the clock where it used to step. Three tests that pinned the chunk hold now book at the cancel instant, so that the new booking's own preparation does not hide the hold. Every test's doc comment gets the same numbers. Old → new:

| Test (file) | Change |
|---|---|
| `rp2b_u01_booking_floor_is_the_one_composition_of_the_earliest_start` (`ezsdr-radio/tests/replay.rs`) | `(15_094_737, 15_095, 0, …)` → `(17_094_737, 17_095, 2_000_000, …)`; two ports `(15_189_474, 15_190, 0, …)` → `(17_189_474, 17_190, 2_000_000, …)`; 2 samples `(15_086_232, 15_087, 0, …)` → `(17_086_232, 17_087, 2_000_000, …)`; stop 3 ms `(18_094_737, 18_095, 3_000_000, …)` → `(20_094_737, 20_095, 5_000_000, …)`; link 20 ms ready `0` → `2_000_000`; stop 84.752 ms + link `(99_846_737, 99_847, 84_752_000, …)` → `(101_846_737, 101_847, 86_752_000, …)`; receipt 100 `(15_095_737, 15_096, 1000, …)` → `(17_095_737, 17_096, 2_001_000, …)`; 7 ms device lead `17_094_737` → `19_094_737`; the share loop `upload + 5_000_000` → `upload + 7_000_000` |
| existing `Upload { … }` literals (`replay.rs` closures at 286/317/355; `admission_tests.rs:304,319`) | gain `prepare: 0`; values unchanged |
| `mr_17_s1_a_replay_repeat_at_its_earliest_start_is_on_time` | `(10, 15_095), (1, 20_379)` → `(10, 17_095), (1, 22_379)` |
| `mr_17_s2_a_replay_repeat_before_its_earliest_start_moves_or_drops` | `15_094` → `17_094`, `15_095` → `17_095` (late by 737 unchanged) |
| `mr_17_s1_two_channels` | `(2, 17_106), (1, 16_053)` → `(2, 19_106), (1, 18_053)` |
| `mr_16_f3_a_two_sample_repeat_is_uploaded_as_its_tiling` | `3_017_246/7` → `3_417_246/7` (floor 17 086 232 at 5 ticks a sample) |
| `mr_17_the_late_decision_reads_the_unrounded_floor` | the repeat is **6 samples** (was 2) and the samples are `1_139_085` (late, 10 ns) / `1_139_086` (was `1_005_749/750`). With the term a 2-sample repeat's floor (1 708 624 ticks) can no longer fall half a tick after a sample at 1.5 ticks a sample. A 6-sample repeat tiles to 8 196 samples (32 784 B, upload 1 008 628 ticks), so its floor of 1 708 628 ticks is half a tick after sample 1 139 085 (1 708 627.5). This keeps RP1-32's half-tick case |
| `mr_17_s1_samples_are_the_waveform`, `mr_16_s6_a_switch_on_a_replay_radio_is_refused` (and its record target), the `stopped_at` helper, `mr_25_a_second_stop_inside_the_window_does_not_cut_the_signal` | the set-up repeat at `15_100` → `17_100`. Through `stopped_at`, `mr_25_updateparameter_after_a_radiating_stop_waits_for_the_bound`, `mr_25_a_second_stop_inside_the_window_keeps_the_busy_end`, `mr_25_a_second_stop_cancelling_an_unissued_repeat_inside_the_window_keeps_the_busy_end` and `mr_25_a_second_stop_between_the_bound_and_the_cut_keeps_the_busy_end` follow without a literal change. `radiated == 89_652` → `87_652` (`104 752 − 17 100`) |
| `mr_16_n6h_a_stop_between_issue_and_start_bounds_from_the_start` | `199_846/7` → `201_846/7`; record target `199_847` → `201_847` |
| `mr_16_n6a_a_repeat_after_a_stop_waits_for_the_bound_then_the_upload_then_the_lead` | `119_846/7` → `121_846/7`; target `121_847` |
| `mr_16_n6a_the_stop_bound_enters_the_floor_unrounded` | `119_846/7` → `121_846/7`. At 200e6/7 Hz: the set-up repeat `431_400` → `488_600` (17.101 ms, past the new 17.095 ms floor), and `1_391_744/5` → `1_448_887/8` (`21 000 000 + 12 616 320 + 17 094 737 = 50 711 057` ticks, 35 a sample) |
| `mr_16_n6b_an_at_between_the_bound_and_the_floor_follows_its_late_policy` | `late_by_ns` `9_846_737` → `11_846_737` |
| `mr_16_n6c_a_cleared_stop_adds_nothing` | `125_094/5` → `127_094/5`. Second case: `115_784/5` → `117_094/5`. The booking is received at 100 ms and cancelled there, so the link is freed at its `ready`, 102 ms. That equals the rebooking's own `ready`, so the chunk hold no longer shows here; `rp_14c` and `mr_16_o1_cancelling_the_only_upload…` pin it |
| `mr_16_o1_uploads_on_one_device_link_are_serialized` | `211_602/3` → `213_602/3` (late by 274 unchanged); the lone booking `108_301` → `110_301` |
| `mr_16_o1_a_cancelled_booking_frees_only_its_own_share_of_the_link` | `211_602_274 − 150_000_000` → `213_602_274 − 150_000_000`; target `211_603` → `213_603` |
| `mr_16_o1_cancelling_the_first_frees_its_share_while_the_second_is_live` | `(150, 314_904)` → `(150, 316_904)`. `(1, 215_362)` and `(50, 264_362)` are unchanged: the hold still sets the second upload's start |
| `mr_16_o1_cancelling_the_only_upload_holds_the_link_for_one_chunk` | the rebooking is decided **at the cancel instant** (drop the `+ 1 ms` step). Literals unchanged (112 061, 161 061): the rebooking is ready 2 ms after the cancel, before the hold's end (2 759 411), so the hold still shows. At `cancel + 1 ms` its own preparation would hide it |
| `mr_16_o1_two_cancels_in_a_row_keep_the_later_hold` | the rebooking is decided at the second cancel, 2 ms (was 3 ms). Literals unchanged (113 060/113 061). A lost second hold would give 112 302 |
| `mr_16_o1_two_devices_have_their_own_links` | `108_302` → `110_302` |
| `mr_16_n5_a_period_over_one_second_is_accepted_and_has_no_lease` | `25_527` → `27_527` (twice) |
| `mr_17_s1_a_replay_repeat_booked_a_lead_ahead_is_on_time_by_that_lead_and_late_by_the_shortfall_otherwise` | leads `15_095_000 / 15_094_000 / 0` → `17_095_000 / 17_094_000 / 0`; late `737` unchanged, `15_094_737` → `17_094_737`; target `15_095` → `17_095` |
| `mr_25_f2_the_replay_stop_window_follows_the_rate` | `window + 15_094_737` → `window + 17_094_737` |
| `mr_25_s7a_a_stop_during_the_upload_cancels_and_a_rebooking_pays_its_own_upload` | `17_094/5` → `19_094/5` (rebooking at 2 ms: `2 + 2 + 15.094737` ms) |
| `mr_17_a_repeat_received_in_the_sample_before_the_clock_s_origin_is_decided_at_its_receipt` | `15_094/5` → `17_094/5` |
| `mr_25_updateparameter_a_stop_before_issue_leaves_no_region_and_no_busy_end` | doc only: the floor is `0.970 s + 2 ms + 15 094 737 ns` (0.990 s still on time) |
| `mr_16_a_refused_replay_repeat_leaves_the_device_link_free_for_the_next_stream` (`mock_radio.rs:5130`) | `harness.step(i64::MAX − 21_700_000)` → `i64::MAX − 24_500_000`. At the old step, s1's floor (now 23 920 725 ticks: 21 120 725 + 2 800 000) overflows. At the new step s0 (25 273 685) is still refused and s1's floor is still `k_max − 82 753`. Doc numbers follow |
| `rp2b_s01d_a_booking_in_the_sample_before_the_clock_s_origin_is_decided_at_its_receipt` (`admission_tests.rs:452`) | `1000 + f.upload_ticks + r.issue_lead()` → `1000 + f.prepare_ticks + f.upload_ticks + r.issue_lead()` |
| `rp2b_e04_a_stop_between_issue_and_at_radiates_from_at_and_is_bound_from_it` (`ezsdr-radio-uhd/tests/fake.rs:16290`) | its hand-built floor gains `+ replay_run::ticks(t.tx_prepare_ns)` |

These follow without an edit because they call the shared composition: `rp_s2`, `rp_f2`, `rp_f3` and the other parity oracles; `Own::floor` and every owner test; the `hw_*` rehearsals (`replay_run.rs`). All passed in the prototype.

## Mutation rows (`plan/maintenance/tools/mutations.json`; each new anchor matches once in the prototype; chmod 644 before `remote_mutate.py`)

| id | crate / test_bin | file | old → new | filter |
|---|---|---|---|---|
| I162-1 | ezsdr-radio / replay | `crates/ezsdr-radio/src/x3xx.rs` | `tx_prepare_ns: 2_000_000` → `tx_prepare_ns: 1_999_999` | `rp_17a` |
| I162-2 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `let prepare = ticks(terms.tx_prepare_ns).map_err(FloorRefusal::Ticks)?;` → `let prepare = ticks(0).map_err(FloorRefusal::Ticks)?;` | `rp_17a` |
| I162-3 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `start_floor(decided, Some(ready), link_free_at, lead, upload, at_or_after, instant)` → `start_floor(decided, stop_bound, link_free_at, lead, upload, at_or_after, instant)` | `rp_17a` |
| I162-4 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `start_floor(decided, stop_bound, None, 0, prepare, &at_or_after, &instant)` → `start_floor(decided, stop_bound, None, 0, 0, &at_or_after, &instant)` | `rp_17a` |
| I162-5 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `upload_ticks: upload, prepare_ticks: prepare })` → `upload_ticks: upload, prepare_ticks: 0 })` | `rp_17a` |
| I162-6 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `\|upload\| upload.ready.min(now.saturating_add(upload.prepare))` → `\|upload\| upload.ready.min(now)` | `rp_17d` |
| I162-7 | ezsdr-radio / replay | `crates/ezsdr-radio/src/replay.rs` | `\|upload\| upload.ready.min(now.saturating_add(upload.prepare))` → `\|upload\| now.saturating_add(upload.prepare)` | `rp_17d` |
| I162-8 | ezsdr-mock-radio / mock_channel | `crates/ezsdr-radio/src/replay.rs` | as I162-6 | `replay::mr_17_c6` |
| I162-9 | ezsdr-mock-radio / mock_channel | `crates/ezsdr-radio/src/replay.rs` | as I162-2 | `replay::mr_17_s1_a_replay_repeat_at_its_earliest_start_is_on_time` |
| I162-10 | ezsdr-mock-radio / mock_channel | `crates/ezsdr-mock-radio/src/lib.rs` | `Upload { order: held.order, ready, dur, prepare }` → `Upload { order: held.order, ready, dur, prepare: 0 }` | `replay::mr_17_c6` |
| I162-11 | ezsdr-radio-uhd / lib | `crates/ezsdr-radio-uhd/src/provider/replay.rs` | `prepare: floor.prepare_ticks });` → `prepare: 0 });` | `rp2b_c14` |
| I162-12 | ezsdr-acceptance / parity | `crates/ezsdr-radio/src/replay.rs` | as I162-2 | `rp_c1_parity` |
| I162-13 | ezsdr-radio / channels | `crates/ezsdr-radio/src/channels.rs` | `(keys::TX_PREPARE_NS, terms.tx_prepare_ns),` → `` | `rm_29_a_replay_description_declares_its_share_and_values` |
| I162-14 | ezsdr-radio / measurement | `crates/ezsdr-radio/src/measurement.rs` | `\| keys::TX_PREPARE_NS` → `` | `rm_35_rule_labels_match_the_declared_comparison_classes` |
| I162-15 | ezsdr-radio / measurement | `crates/ezsdr-radio/src/measurement.rs` | `keys::TX_PREPARE_NS => Worst::Number(description.replay?.tx_prepare_ns as f64),` → `keys::TX_PREPARE_NS => Worst::Number(0.0),` | `rm_35_a_replay_record_covers_the_replay_keys_exactly` |
| I162-16 | ezsdr-radio / radio_model | `crates/ezsdr-radio/src/lib.rs` | `key_decl(keys::TX_PREPARE_NS, Int, false, Reject, None),` → `` | `rm_04_the_key_table_is_exactly_the_declared_one` |

No UHD-only row for the term itself: the UHD admission calls the shared `booking_floor` (unchanged signature), and its oracle tests compare against the same composition. I162-12 (parity, a fixed `at` against an independent run of both Providers) and I162-11 (the declared upload) cover the UHD side.

Existing rows: all anchors stay matched once (RP2C-20, RP1-23b, RP1-12f, RP2B-285/286/298/303/304, RP1-28e–h, N47S4-21; the prototype keeps their lines verbatim). Rows whose filter test had its literals shifted (RP1-24 `mr_16_n6c`, RP1-27 `mr_25_s7a`, RP1-28*, RP2B-288/298/304 `mr_16_o1_*`, RP1-32 `mr_17_the_late_decision…`, RP1-47 `mr_16_a_refused…`) must still kill their mutants. The test changes above were chosen to keep each one's distinguishing case: the hold made visible, the half-tick kept, the overflow kept. Confirm with `remote_mutate.py all` before review (§9 step 6).

## Gate commands

- `cargo test -p ezsdr-radio`
- `-p ezsdr-mock-radio`
- `-p ezsdr-radio-uhd --lib`
- `-p ezsdr-radio-uhd --test fake replay_entry`
- `-p ezsdr-acceptance --test parity rp_`
- `cargo clippy --all-targets`, `cargo fmt --all`, `rules.py --base fc117ec3`
- `remote_mutate.py` on the I162 rows and on the existing rows named above
