# 8b-5 — final test plan (v3), verbatim except local paths

---- test-plan.md

# 8b-5 test plan v3 (phase A) — MockRadio over several devices

## v3 changes (Terra's re-check `terra-recheck.md`, dispositions `recheck-dispositions.md`)

| Finding | Change | Section |
|---|---|---|
| R1 S12 differential reuses the CBX device-1 fake with a UBX layout | 8b-5b: S12's differential uses a fresh device-1 UBX fake with a matching RX/TX layout; the CBX case stays in its own fixture (8b-5b) | 3 (test 1) |
| R2 S10: `headers()` drains the port | the drained headers are kept and used for both assertions | 1 (S10) |
| R3 S11: the c0 to c1 case must be across devices | the c0 to c1 case uses `devices: 2` with c0 on device 0 and c1 on device 1 | 1 (S11) |


## v2 changes (Sol's review `sol-plan.md`, dispositions `plan-dispositions.md`)

| Finding | Change | Section |
|---|---|---|
| M1 empty layouts fail (`the layout names no front end`) | S4 uses one front end on device 63 for every value; S12 adds `devices: 3`, one front end on device 0 and a three-entry `link_gbps` | 1 (S4, S12) |
| M2 EA-7d twin refused at assembly | the four optional keys are removed from the default profile's selector | 3 (twin) |
| M3 S6 wrong domain, a common delay passes | each port drained once, two blocks, each header converted through its own SampleClock to the nonzero `T0` on the shared root; ratios and a nonzero ramp value pinned | 1 (S6) |
| M4 differential agrees on a shared wrong answer | RM-31 on device 1 slot A with expected key and reason, expected applied values, presence of every key, a CBX on device 1, asymmetric `link_gbps` with the 100000000 cap | 3 (tests 1, 2) |
| S7-S11 coverage partial | S7 goes to the differential; S10 gets a delivered-block check and S11 a c0 to c1 case (small additions to the existing tests) | 1 (S7-S11 rows) |
| missing scenarios | `devices: 1` equals the default; `args`/`clock_source`/`time_source` refused one by one at N=2; UHD refuses `devices`; a same-device pair in one stream at N=2; a positive N=2 Session (Arbitrary root, binding body, no `device` section) | 1, 3 |
| mutation rows | N8B5-7 dropped (redundant with -3); -4/-5 anchor the whole devices-only chain; P16 stays matching; N8B4A-15/16/23/25 matched once by Sol at 7d84bd95 | 2 |
| spec | MR-6 item 4 and its test line, MR-2's closing sentence, EA-7d's test reference | 4 |
| staging | 8b-5a stands alone (construction, coercion, alignment, its spec edits); 8b-5b adds the differential, the Session test and the EA-7d reference | 5 |
| open questions | closed by Sol: no Authority; `FakeDevice::bundle_on`; `[200000000, 200000000]` valid; `Scalar::try_from(2.0)` is a `Num`; the S3 text has literal backticks around `link_gbps` | 3, 6 |


Author: implementer (phase A, read only), 2026-12-03, on `main` 7d84bd95. Evidence is `path:line`; INFERRED marks what I did not build or run. No build was run. Design: `design.md` option C, Q1-Q5 settled, Fable m1/m2/m3/m5 adopted.

## 0. The code change the plan tests

In `crates/ezsdr-mock-radio/src/lib.rs::from_binding` (`:361-416`) only:
1. `"devices"` joins the allowed keys through the x3xx-only chain (as `x3xx::SELECTOR_KEYS` does now, `:381`), so `ideal` refuses it as `unsupported selector key` (same path as `master_clock_hz`, `mock_radio.rs:478-483`).
2. `devices` is read like `block_len_jitter` (`:393`): absent = 1; `Scalar::Int(n)` with `(1..=64).contains(n)` checked on the `i64` before any cast; anything else = `MR-2: selector `devices` must be an Int in 1..=64`.
3. `ProfileKind::X3xx => channels::from_selector_with(&binding.selector, devices)` (`:415`).

`channels::from_selector` stays (callers `measurement.rs:681,701`, `ezsdr-radio` tests, `x3xx.rs` acceptance); only its doc comment `channels.rs:149` loses "MockRadio's call". Mutation row N8B4A-16 anchors `from_selector_with(selector, 1)` in that wrapper; it still matches once, and the Mock's new call text differs.

## 1. Sequences and tests (8b-5a)

Common wrong implementation W0 = the Mock passes 1 (or never reads `devices`). It fails S2, S3, S5, S6, S12.

New tests in `crates/ezsdr-mock-radio/tests/mock_radio.rs` (helpers there: `binding("x3xx")`, `layout_support::mock_x3xx_selector`, `request`, `eq`; test bin `mock_radio`). Each builds a selector with `layout_support::mock_x3xx_selector("mock", rx, tx)` then inserts `devices`.

| Seq | Test (file, name) | Asserts / how observed | Wrong implementation that fails it |
|---|---|---|---|
| S1 no `devices`, `rx: ["1:A:ubx:0"]` | existing `mr_02_from_binding_refusals` (`mock_radio.rs:415`, assertion `:449-452`); edit only the comment "The Mock has one timekeeper" to "by default". Observed: `from_binding` Err message `contains("names timekeeper 1; this binding has 1 device(s), numbered 0 to 0")` | default 1 | default 2 (row N8B5-6); an inferred count (C') |
| S2 `devices: 2`, `rx: ["0:A:ubx:0","1:A:ubx:0"]`, `tx` the same | new `mr_02_devices_2_admits_a_layout_over_two_devices` | `from_binding` Ok; `instance().tree.capabilities` has `radio.rx.c0.stream` and `radio.rx.c1.stream` (and tx c0, c1; no `c2`); `Range{-1, 1}`. Then `rx: ["2:A:ubx:0"]` with `devices: 2` is refused with `names timekeeper 2; this binding has 2 device(s), numbered 0 to 1` (pins the count text and `>=` boundary). | W0 (device 1 refused); count passed as `devices - 1` or `devices + 1` (element 2 admitted); `devices` read but dropped from the allowed keys |
| S12 (a) `devices: 2`, `rx: ["1:A:ubx:0"]`, `tx: []` (device 0 named by no element); (b) `devices: 3`, `rx: ["0:A:ubx:0"]`, `tx: []`, `link_gbps: [1, 1, 10]` | new `mr_02_a_device_no_element_names_is_admitted` | (a) and (b) `from_binding` Ok; (a) has one receive channel c0 and `coerce` of `radio.rx.c0.stream = 0` is applied with no rejection (UHD twin `fake.rs:6896-6902`). In (b) a count inferred from the elements (1) refuses the three-entry list (`has 3 entries; this binding has 1 timekeepers`), so only the right count admits it. An empty layout is not used: it is refused (`channels.rs:317`). | count inferred from the elements (C'), or from the highest device named; a Mock that demands an element on every device |
| S3 `devices: 2`, `link_gbps: [10]` | new `mr_02_devices_2_shared_lists_have_one_entry_per_device` | refused with the text of `per_timekeeper` (`channels.rs:125`): ``the layout's `link_gbps` has 1 entries; this binding has 2 timekeepers, one entry each`` (backticks literal; the implementer copies the string from the source). `link_gbps: [10, 10]`, `image: ["hg","xg"]`, `links: [1,2]`, `master_clock_hz: [200000000, 200000000]` admitted. Without `devices`, `link_gbps: [10, 10]` is refused. | W0; lists compared with `<=` |
| S3b `devices: 2` with `args`, `clock_source`, `time_source` (one at a time, valid UHD values) | new `mr_02_devices_2_still_refuses_the_uhd_keys` | each refused `MR-2: unsupported selector key `<key>`` (P4); the Q2 decision pinned at N=2 | a Mock that accepts the UHD source keys once `devices` is set |
| S4 bad `devices` | new `mr_02_devices_is_an_int_1_to_64_on_x3xx_only` | every case uses one valid front end, `rx: ["63:A:ubx:0"]`, `tx: []` (an empty layout is refused by `channels.rs:317`). `devices: 64` Ok; `65` with the same layout is refused by the key check (message `MR-2: selector `devices` must be an Int in 1..=64`, not a layout error); so are `0`, `-1`, `i64::MAX`, `4294967297` (a cast through `u32` would give 1 and a layout error instead), `"2"`, `2.0` (`Scalar::try_from(2.0)`, a `Num`), `true`, `[2]`. `devices: 1` with `rx: ["0:A:ubx:0"]` and one-entry lists gives a tree equal to the binding without `devices`. An `ideal` binding with `devices: 2` is refused with ``unsupported selector key `devices` ``. | bound widened (65 admitted, N8B5-2); 0 admitted (N8B5-3: `from_selector_with(.., 0)` indexes `images[0]`, `channels.rs:156`, and panics, so the test fails); range checked after an `as u32` cast; Float or Str coerced to Int; `ideal` accepting the key (N8B5-5); `devices: 1` unlike the default |
| S5 `devices: 2`, c0 (device 0) and c1 (device 1) in one rx stream; plus a same-device pair | new `rm_39_a_mock_with_two_devices_refuses_a_stream_across_them` | layout A `rx ["0:A:ubx:0","1:A:ubx:0"]`: `radio.coerce(request([c0.stream = 0, c1.stream = 0]))` is Ok with exactly one `rejected` row, key `radio.rx.c1.stream`, reason `== "RM-39: rx stream s0 holds channel c0 of timekeeper 0 and channel c1 of timekeeper 1; a stream lives on one device"` (`fake.rs:6880`); `applied` has c0.stream and not c1.stream (shape of `tests/channels.rs:498-505`). The same channels in streams 0 and 1 are admitted. Layout B `rx ["0:A:ubx:0","0:B:ubx:0","1:A:ubx:0"]`: c0 and c1 (both device 0) in stream 0 with c2 in stream 1 is admitted with no rejection (the Provider-level positive pair, as `fake.rs:6896-6902`). Observed through `Provider::coerce` = `Profile::coerce` -> `Description::coerce` -> `violations` (`profile.rs:82-83`). | a Mock whose `Profile`/`Description` flattens every element to device 0; skipping `violations`; refusing every two-channel stream at N = 2; N8B4A-23 is also killed here |
| S6 two streams, one per device, one rate, one `at`, `ramp` | new `mr_02_streams_of_two_devices_start_at_one_instant_aligned` in `mock_layout.rs` (`built(Layout{..})`, `ports: &["rx0","rx1"]`) | selector `[("devices", count(2)), ("rx_test_pattern", "ramp")]`, `rx: elements(&["0:A:ubx:0","1:A:ubx:0"])`, constraints `radio.rx.c1.stream = 1` (c0's stream 0 is added by the harness), both rates 1 MS/s; `arm_start(T0)` with `T0` the harness constant (asserted nonzero); `step` past two blocks; drain each port once (`headers`/`blocks` drain). Assert: two blocks on each port; `clocks_of("mock/rx/s0")` and `clocks_of("mock/rx/s1")` each hold one record, with distinct domains and `root_ticks_per_tick == Rational(1000, 1)` (as `mr_39...`); each first header, converted through its own record (`origin.ticks_in(ROOT) + header ticks_in(its domain) * ratio`, as `fake.rs:6845-6847`), equals `T0` (so a delay common to both fails); the second headers are `len` apart on both; the second block's first sample `re` is the same nonzero `len / 65536` on both ports (convention of `mr_13...`; the implementer takes the value from the source). Never `ticks_in(ROOT)` on a header (DomainMismatch). Pins the KL-16 sentence. | a Mock that offsets device 1 or starts it later; a common delay on both (fails the `T0` equality); streams started in sequence; device-dependent `re`; both on one SampleClock |
| S7 RM-31 per (device, slot) | not added to the Mock | `rm_31_full_duplex_cases` (`tests/channels.rs:850`) covers device 0 only: same board refused, other slot admitted. The device-1 same-slot case is a row of the 8b-5b differential (section 3, test 2) |
| S8 RM-32 across devices | not added to the Mock | `rm_32_a_throughput_boundary_across_two_1gbe_links` (`:447`: 160 MB/s aggregate refused, each alone admitted, mixed-link refusal) and `rm_32_the_instance_link_is_the_slowest` (`:434`, both orders); the 8b-5b differential adds asymmetric `link_gbps` on both Providers |
| S9 `device_lost` at N | not added | partial coverage, enough for a device-blind runtime: `mr_20_a_lost_device_stops_every_layout_stream` (`mock_layout.rs:937`: both RX clock ends and both held TX cancellations) and `v58_05_device_lost_aborts_with_full_cleanup` (`ezsdr-acceptance/tests/v58.rs:223`: Run-level `DEVICE_LOST`) |
| S10 `rx_overflow` at N | existing `mr_21_a_fault_cuts_the_lowest_running_receive_stream` (`mock_layout.rs:798`), strengthened | its unaffected-stream `.all()` also passes when `rx1` delivers nothing: add `assert!(!blocks.is_empty())` (a delivered block) before the continuity check, keeping the drained headers for both assertions (R2: `headers()` drains the port). Small edit of an existing test; no new row |
| S11 coupling across devices | existing `mr_31_a_layout_instance_joins_simulation_channel` (`mock_layout.rs:755`), extended | the existing `ideal` c0 to c0 loopback passes even if a coupling to c1 is routed to c0: add one c0 to c1 case with `devices: 2`, c0 on device 0 and c1 on device 1 (TX c0 into RX c1, RX c0 sees nothing of it; R3) so the logical-channel claim is pinned. Small addition; no new row |

Mock tests use no clock waits or threads: all pure or on the manual `ManualTimeAuthority` of `mock_layout.rs` (no 20-run repeat needed). Test names are chosen to match the filters of the mutation rows.

`*Test:*` lines (format AGENTS §2): MR-2 gains `mr_02_devices_2_admits_a_layout_over_two_devices`, `mr_02_a_device_no_element_names_is_admitted`, `mr_02_devices_2_shared_lists_have_one_entry_per_device`, `mr_02_devices_2_still_refuses_the_uhd_keys`, `mr_02_devices_is_an_int_1_to_64_on_x3xx_only`; MR-6 (item 4) and RM-39 gain `rm_39_a_mock_with_two_devices_refuses_a_stream_across_them`; the KL-16 sentence's pin is `mr_02_streams_of_two_devices_start_at_one_instant_aligned`.

## 2. Mutation rows (`plan/maintenance/tools/mutations.json`, ids `N8B5-n`, crate `ezsdr-mock-radio`, `test_bin` `mock_radio` unless noted)

`old`/`new` are the expected post-implementation tokens; the implementer re-reads the final formatted source and checks each `old` matches exactly once through `anchor.py` and `rules.py`. Sol matched N8B4A-15, -16, -23 and -25 once at 7d84bd95; after the step they must still match once (the wrapper `from_selector` stays, its `from_selector_with(selector, 1)` text is unchanged) and P16 (`.chain(x3xx::SELECTOR_KEYS.into_iter().filter(|_| kind == ProfileKind::X3xx))`, `mutations.json:3685`) must too; if the formatter or the edit disturbs P16, it is re-anchored with its original mutation (all layout keys allowed under `ideal`).

| Id | file | old -> new | Killing test |
|---|---|---|---|
| N8B5-1 | `crates/ezsdr-mock-radio/src/lib.rs` | `channels::from_selector_with(&binding.selector, devices)` -> `channels::from_selector_with(&binding.selector, 1)` | `mr_02_devices_2_admits_a_layout_over_two_devices` (also S3, S5, S12) |
| N8B5-2 | same | the upper bound `64` of the `devices` range -> `65` (`(1..=64).contains(n)` -> `(1..=65).contains(n)`) | `mr_02_devices_is_an_int_1_to_64_on_x3xx_only` (65) |
| N8B5-3 | same | the lower bound `1` -> `0` (`(1..=64)` -> `(0..=64)`) | same (0: the mutant reaches `images[0]` with no timekeeper and panics) |
| N8B5-4 | same | the whole devices-only chain `.chain(["devices"].into_iter().filter(|_| kind == ProfileKind::X3xx))` -> removed | `mr_02_devices_2_admits_a_layout_over_two_devices` (`unsupported selector key`) |
| N8B5-5 | same | the same whole chain -> `.chain(["devices"])` (all profiles) | `mr_02_devices_is_an_int_1_to_64_on_x3xx_only` (`ideal` case) |
| N8B5-6 | same | the default `None => 1` of `devices` -> `None => 2` | `mr_02_from_binding_refusals` (S1: `1:A:ubx:0` must be refused) |

Design §8's three rows are N8B5-1, -2 and -4; -3, -5 and -6 are mine, each a distinct wrong implementation with one named killer. The earlier guard-removal row is dropped: with 0 it reaches the same first observable kill as -3 (the index panic). If the bound is written `n >= 1 && n <= 64`, rows -2 and -3 anchor the literals `64` and `1`. The anchors are whole chains, not a bare `"devices"` or a bare `.filter(...)`, which would match twice (allowlist and lookup; the P16 chain). No row for S6 (the KL-16 pin; W0 also fails it) or for the shared `channels.rs` (N8B4A-15..25 stand). Row P16's killer `mr_02_from_binding_refusals` is unchanged.

## 3. Sub-step 8b-5b (tests only; Mock vs UHD at N = 2)

Files: `crates/ezsdr-acceptance/tests/x3xx.rs` (the crate depends on `ezsdr-radio-uhd`, `Cargo.toml:23`) and `crates/ezsdr-server/tests/protocol.rs`.

Helpers in `x3xx.rs`:
- `uhd_binding_two(selector)`: `args: ["a","b"]` (as `fake.rs:6755`), `clock_source` and `time_source` `["internal","external"]` (Fable m1: D-4 refuses an `internal` follower, `devices.rs:105-111`), module `ezsdr.radio.uhd` 0.4.0.
- the Bundle: `FakeDevice::bundle_on(vec![cfg0, cfg1], &HostClock::manual())` (`device.rs:1123`; Sol: it shares one manual host clock, so `Bundle::new` accepts it). `UhdRadio::from_binding(&binding, bundle)` needs no Authority and allows an unset time check (Sol, `provider/mod.rs:261,400`).
- `mock_two(selector)`: `mock_binding` plus `devices: 2`.

Tests (all call `Description` / `from_binding` / `coerce` only: no Run, thread or wall clock, so no repeats):

1. `d3_two_devices_the_two_providers_describe_the_layout_alike`. Layout `rx` and `tx` `["0:A:ubx:0", "1:A:cbx:0"]`; device 1's config `front_ends: ["CBX-120"]`, device 0's `["UBX"]`. For every key of `BOARD_KEYS` in its c0 and c1 form, plus `radio.rx.c0.stream`, `radio.rx.c1.stream`, `radio.tx.c1.stream` and the shared ones: `.expect` the key present on both Providers (a key missing from both no longer passes a `get` comparison), and the two values equal. The board makes the numbering observable: on both Providers c0's `phase_behavior_on_retune` is `random_unless_timed_tune` and c1's is `random`, and c1's default `frequency_hz` is 2.45 GHz against c0's 1 GHz; a reversed or per-device numbering swaps them. Children equal modulo the `mock`/`usrp` prefix. S12 (R1: a fresh device-1 fake with `front_ends ["UBX"]` and a matching `rx`/`tx` UBX layout, not the CBX fixture): `rx: ["1:A:ubx:0"]` gives equal capabilities and `from_binding` Ok on both.
   Wrong implementation: the Mock count differs from the UHD's; channels numbered per device on one Provider.
2. `d3_two_devices_the_two_providers_refuse_and_admit_alike`. A table over both Providers' `coerce` on layout `rx` and `tx` `["0:A:ubx:0", "1:A:ubx:0"]`, each row asserting the expected `(key, reason)` list (and the expected `applied` values for admitted rows) as well as `reports[0] == reports[1]` (equality alone passes on a shared wrong answer):
   - (a) rx c0 = 0 and c1 = 0: one rejection, key `radio.rx.c1.stream`, the RM-39 text of S5;
   - (b) rx c0 = 0, c1 = 1: no rejection, both streams applied;
   - (c) RM-31, device 1 slot A: tx c1 in stream 0 with rx c1 antenna `TX/RX`: one rejection, key `radio.rx.c1.antenna`, reason ``RM-31: receive channel c1 of `ubx` cannot use antenna TX/RX while transmit channel c1 is in a stream`` (text of `channels.rs:688`, copied from the source), antenna not applied;
   - (d) tx c1 in stream 0 with rx c0 antenna `TX/RX`: admitted, `applied` antenna `TX/RX` (device 0's transmit is not in a stream: RM-31 is per (device, slot));
   - (e) RM-32 with asymmetric links, run for `link_gbps: [1, 10]` and `[10, 1]`: 20 MS/s on each of two streams (160 MB/s) refused `RM-32: rx needs 160000000 B/s, one link carries 100000000` in both orders; one stream alone at 20 MS/s admitted; so the cap is the minimum, not the first or the fastest link.
   Wrong implementation: RM-31 or RM-32 ignoring device 1, or judging per device, in the shared code (both Providers agree on the wrong answer); the two Providers building different Descriptions at N = 2.
3. `d3_two_devices_the_two_providers_refuse_a_layout_alike`. Refusals compared after stripping `MR-2: ` and `UR-5: `: element `2:A:ubx:0` gives ``names timekeeper 2; this binding has 2 device(s), numbered 0 to 1``; `link_gbps: [10]` gives the S3 text; both equal and containing those texts. Reverse check: the UHD Provider refuses `devices: 2` (valid `args`) as `UR-5: unsupported selector key `devices``.
   Wrong implementation: a count off by one on either side; the UHD Module accepting the Mock's key.

Server tests, `crates/ezsdr-server/tests/protocol.rs` (Mock; no `alone()` guard, no fake device):
- Mock twin of EA-7d, `ea_07_rm_39_is_refused_at_connect_with_initial_on_the_mock`, beside the UHD test (`:2497`). Profile `ezsdr_server::default_profile(dir)` (`catalogue.rs:260`) with `devices: 2` and `rx: ["0:A:ubx:0","1:A:ubx:0"]`, and the four one-entry lists (`master_clock_hz`, `image`, `links`, `link_gbps`) removed from the selector (Sol M2: with `devices: 2` a one-entry list is refused at assembly, as `ErrorKind::Refused` with no Run termination). Initial: stream 0 with channels 0 and 1 (`:2499-2503`); `connect_refused`. Assert `ErrorKind::Ended`, `Termination::Failed { stage: Stage::Validate, reason }`, `reason` containing `radio.rx.c1.stream` and the RM-39 text (the two substrings of `:2507`). Wrong implementation: count 1 (fails at assembly on the device-1 element, not at Validate); a Mock Validate that skips `violations`.
- Positive N = 2 Session, `ea_07_a_mock_with_two_devices_runs_a_session`: the same profile, initial two rx streams (stream 0 = c0, stream 1 = c1), a short advance; assert the Run's root epoch is `Arbitrary { set_by: "sim.run_start" }` (as `protocol.rs:426`), `manifest.binding.body` records `devices: 2` and the two-device layout, and the Manifest holds no `device` section (D-5, Q4). Wrong implementation: a Mock that records a `device` section or a `Pps` root at N = 2.
- EA-7d's spec text already says "one binding"; its test line gains both Mock tests.

8b-5b has no mutation rows of its own; N8B5-1 is also killed by tests 1-3 and the twin.

## 4. What the step makes false (text to edit in the same commit, rule format: normative, no history)

- `design/07` RM-28 (`:305`): "the UHD Module gives its device count and MockRadio, through `from_selector`, one" -> MockRadio gives its `devices` (MR-2). RM-28 and RM-39 test lines gain the Mock tests. One *Changes* row (RM-28, RM-39).
- `design/09` MR-2 (`:30-39`): selector table gains `devices` (int 1..=64, default 1, `x3xx` only: the number of X3xx devices, numbered 0 to N-1); shared lists "absent or one entry per device" (the text names the key `devices`; the refusal texts say "timekeeper" and are unchanged, m5); "every refusal `from_selector_with(selector, devices)` makes". MR-2's closing sentence (`:43`, "`rx` and `tx` are accepted selector keys ... every other selector key is refused") is reworded to agree with the table (`devices`, `master_clock_hz`, `image`, `links`, `link_gbps`, `id`, `block_len_jitter`, `rx_test_pattern`, `arm_after` are accepted on `x3xx`; `devices` and the layout keys are refused on `ideal`). **MR-6 item 4** (`:93`): names RM-32's judgement only; it becomes "RM-30's whole-configuration judgement (`violations`: RM-31, RM-32, RM-39) over the resulting configuration", with RM-32's reason text kept and RM-39's reason added; its `*Test:*` line (`:96`) gains `rm_39_a_mock_with_two_devices_refuses_a_stream_across_them`. M1 (`:271`): one instance holds N devices on one clock, still one resource per instance (MR-7); the "multi-device Mock is 8b's" ceiling goes. §8 Deferred (`:399`): keep "a per-device offset and per-device loss", drop "a Mock that emulates several devices". *Changes* row.
- `design/03` SB-23 (`:269`): "no accepted rule pins a Mock selector key here" -> MR-2 pins `devices`; the "several motherboards is 8b's work" clause goes. Its test line keeps the Kernel half and names MR-2's tests.
- `design/16` EA-7d (`:50`): wording already covers one binding; the test line gains the two Mock server tests (8b-5b).
- `design/18` UR-5 (`:170`): the wrapper description stays correct; no edit.
- `crates/ezsdr-radio/src/channels.rs:149` comment ("MockRadio's call"); `mock_radio.rs:449` comment ("The Mock has one timekeeper" -> by default).
- Orchestrator's, from the owner: KL-16 (alignment sentence plus m4's loss clause) and KL-14 (RM-32 at N >= 2 plus m6's workaround, Status naming #130). They must say: the devices of one Mock share one clock exactly, no offset, no coherence declared; a loss stops all devices at the instant; the limit is one link, the slowest device's, over the sum of every device's channels (INFERRED on hardware). The KL-16 pin is S6.
- Leftover check: after the edit, `grep -rn "from_selector(" crates`: keep the wrapper while `measurement.rs:681,701`, the `ezsdr-radio` tests or acceptance call it; otherwise delete it and re-anchor N8B4A-16.

## 5. Staging and gate notes

- **8b-5a stands alone** and leaves the tree green: the `devices` key and its three-line code change; the Mock tests S1-S6, S3b, S12 and the S10/S11 additions; N8B5-1 to -6; the spec edits of section 4 except EA-7d, plus the comments. It needs no UHD fake.
- **8b-5b** adds the three differential tests, the Mock twin of EA-7d, the positive N = 2 Session test and EA-7d's test reference; tests only. Both land as one squashed commit.
- No verdict depends on a scheduler or wall time: the Mock harness advances its manual clock explicitly, the differential never streams, and the refusal exits before arm (Sol); no 20-run repeat is needed.
- `cargo fmt --all` after edits; rows run only through `remote_mutate.py` (targeted: N8B5-1..6, P16, N8B4A-15, -16, -23, -25; full lists at the sub-step commit and before Sol's code review); `rules.py --base 7d84bd95`; no schema is touched, so `schema_freeze` is unaffected.

## 6. Open questions

Closed by Sol: no Authority is needed; `FakeDevice::bundle_on` with one manual host clock; `[200000000, 200000000]` is valid at N = 2; `Scalar::try_from(2.0)` is a `Num`; the S3 text carries literal backticks around `link_gbps`.

Still open, for phase B to settle and report:
1. Every mutation anchor above is an expectation; each `old` is checked once through `anchor.py` against the formatted implementation.
2. The ramp value (`len / 65536`) and the RM-31 reason string are taken from the source at implementation time; I read `channels.rs:688` but did not run anything.
3. Whether `FakeConfig { front_ends: ["CBX-120"] }` on a device with only slot A is accepted by `from_binding` (INFERRED from `front_ends` of length <= 2, `device.rs:1133`); if not, the CBX device lists two entries.
4. Whether the default profile's `rx0` recorder remains valid in the positive Session with two streams (Sol says it does for the refusal; the Session test is not run).
