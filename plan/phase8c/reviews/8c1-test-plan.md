# 8c-1 — test plan, revision 2 (2026-12-08, after Sol's and Neon's reviews and the orchestrator's dispositions)

Start commit `40a6873b`, main tree the main tree. Rev 1 is kept as `test-plan-rev1.md`. No code, spec text or commit in this run; nothing was built; no `mutate.py`. VERIFIED = read in code, spec or decision text; INFERRED = my reading of how code will behave, to be confirmed when the implementer reads the named function. Line numbers below were re-read at `40a6873b`; where a reviewer corrected a rev 1 line number it is the corrected one.

`[OWNER PENDING: O1/O2/O3]` marks every place that waits for the owner; each carries the recommendation and what changes if the owner decides otherwise.

## A. Rev 1 -> rev 2 mapping (finding -> where rev 2 answers it)

| finding | answered in |
|---|---|
| Sol M1, Neon M1 (N6 omits the lead after a Stop; the late decision is not floored) | 2 (`start_floor_ticks`), 3.3 `mr_16_n6a/b/c`, row RP1-22/23 |
| Sol M2 (two bookings spend one link's bandwidth) | O1 in section 11, 2 (`link_free_at`), 3.3 `mr_16_o1_*` [OWNER PENDING: O1] |
| Sol M3 (S7 passes with a live upload) | 3.3 `mr_25_s7a/b/c` |
| Sol M4, Neon minor 1 (N5 bounds vs whole words, guards) | 2 (`sub_period_parts`), 3.1 `rp_11` |
| Sol M5, Neon M2C, Neon OQ3 (host +5 in Replay output; exclusive cut; overflow test) | 1.6, 3.3 `mr_25_f5`, `mr_25_f2`, `mr_25_overflow`, `mr_32_*` |
| Sol M6 (S1 passes with wrong samples) | 3.3 `mr_17_s1_samples` |
| Sol M7, Neon M5 (zero-TX layouts) | 1.5, 2 (`NoChannels`), 3.1 `rp_03`, 3.2 `rm_29_*zero_tx*`, 3.3 `mr_02_*` |
| Sol M8 (refusal reaches the user) | 3.3 S3-S6 (Action id, reason), 3.4 Python test, section 5 EA-16 |
| Neon M2A/B (Stop wiring: issue edge, no region/busy end before issue) | 3.3 `mr_25_n4`, `mr_25_s7c`, `mr_25_updateparameter`, 8 (`+32` of `handed_end`) |
| Neon M3 (F2 probe cannot fail a host window) | 3.3 `mr_25_f2` (probe table) |
| Neon M4 (two channels, per-stream W untested at Mock level) | 3.3 `mr_17_s1_two_channels`, `mr_25_f2_two_streams`, rows RP1-26/27 |
| Neon M6 (sub-step 1b not green) | 3.5 audit, 7 (sub-steps) |
| Sol minors (arithmetic, rp_04, rp_09, S2, F3, S4A-07/08, uhd no-run, RM-7, KL-16 in 1b) | 3.1 `rp_04`, `rp_09`, 3.3 S2/F3, 3.5, 5, 7 |
| Neon minors (MR-43, RM-35 citation, `measurement.rs:100-106`, archived records, `:5407`, line slips) | 3.5, 5, 0 |
| Sol Q1/Neon OQ1, Q2/OQ2 (key names, issue lead) | O2 section 10, 1.2 [OWNER PENDING: O2] |
| Sol Q6 (Stop exactly at the issue instant) | O3 in section 11, 3.3 `mr_25_n4` [OWNER PENDING: O3] |
| Q4 justification (Neon OQ4), Q5, Q7, Q8, Q9, Q10 | 1.4, 1.7, 5, 11 (decided items) |

## 0. What the code looks like now (VERIFIED at `40a6873b`)

- `channels::Description::new(layout, block_len, &ProviderTerms)` (`crates/ezsdr-radio/src/channels.rs:436`); `ProviderTerms` (`x3xx.rs:451`): Mock `268_435_456 / 2` (`crates/ezsdr-mock-radio/src/profile.rs:47`), UHD `u32::MAX / 1` (`crates/ezsdr-radio-uhd/src/profile.rs:23`). `capabilities()` is `channels.rs:511-551`; `radio_keys()` is `lib.rs:157-192`; `TimingEnvelope` `lib.rs:549`, `PerformanceEnvelope` `lib.rs:567`; `rule()`/`profile_value()` `measurement.rs:294-373`.
- The Mock reads its own selector keys in `from_binding` (`crates/ezsdr-mock-radio/src/lib.rs:407-460`); the UHD Module's list is `x3xx::SELECTOR_KEYS` plus its own (`crates/ezsdr-radio-uhd/src/provider/mod.rs:259`). A key kept out of `SELECTOR_KEYS` is refused by UHD for free.
- Mock booking path: `handle_tx_burst` (`lib.rs:1739-1900`): repeat gate `:1750` before the bytes gate `:1755`; `late_policy.decide(.., device_lead)` and `ordinary_k(decided, lead, ..)` `:1774-1784`; stop `stop_tx` `:1262-1292` with one stream-agnostic `tx_window()` `:1527`; `tx_handed_end` `:1550-1556`. Shared arithmetic: `staging.rs:1655-1681` (`ordinary_k`, `stop_sample`, `stop_bound`, `handover_horizon`); `Bookings::halt_at` `staging.rs:1342`, `Bookings::stop(bound)` `:1154-1160`; `segment::handed_end` `segment.rs:179-188` (a held repeat counts as handed only when `start + 32 <= window_end`).
- `x3xx::rx_span_ticks(samples, ratio, allowance)` (`x3xx.rs:423`) is `ceil(samples * ratio) + allowance` = the W arithmetic; reused, not copied.
- RM-39: a stream's channels are on one timekeeper (`design/07-radio-model.md:385`, `channels.rs:754-773`): a stream cannot span devices, so "summed over the stream's ports" is already per device.
- The server drops a `COMMAND_REJECTED` that does not name a dispatched Action (`crates/ezsdr-server/src/lib.rs:628`, `refused`), so a refusal with a wrong or missing id never raises `Rejected` in Python.
- Mock tests: `crates/ezsdr-mock-radio/tests/mock_radio.rs`, `Harness::new(profile, constraints, selector_overrides, env, link)` (`:291`).

## 1. Plan-level choices

1. **Values and functions** live in `crates/ezsdr-radio/src/replay.rs` (pure) and `x3xx.rs` (numbers): `x3xx::replay_terms(link_gbps) -> ReplayTerms { tx_upload_bytes_per_s, tx_upload_fixed_ns, tx_stop_held_samples, tx_issue_lead_ns }`: 10 GbE `380_000_000 / 10_000_000 ns`, 1 GbE `95_000_000 / 15_000_000 ns`, N `74_752`, issue lead `5_000_000 ns` (decided: one value for every rate and port count). T is the existing `radio.timing.tx_in_flight_ns` (10 ms). K = 4096 words stays provisional in the spec and the record.
2. **Keys** [OWNER PENDING: O2] (proposal in section 10): `radio.perf.tx_upload_bytes_per_s` (U, RM-35 `UpperBound`), `radio.perf.tx_upload_fixed_ns` (C, `LowerBound`), `radio.timing.tx_stop_held_samples` (N, `LowerBound`), `radio.timing.tx_issue_lead_ns` (issue lead, `LowerBound`, decided as a declared timing key). All four are in the `radio_keys()` table; they appear in `capabilities()`, `profile_values()` and the envelope only on a Replay radio (`Description.replay: Option<ReplayTerms>`). Reason: RM-35 requires exact coverage, so always-declared keys would add rows to every host fixture and the three archived hardware records (`crates/ezsdr-radio/measurements/*.json`) and a host `U = 0` would be false.
3. **`replay` selector** is a Mock-only key (not in `x3xx::SELECTOR_KEYS`), read by `channels::from_selector_with` into `Layout::X3xx { replay: bool }` (absent false; non-Bool refused; `ideal` never reads it, so refuses it as unsupported). It is enabled in the Mock in sub-step 8c-1c, together with its start and Stop behaviours (section 7). 8c-2b adds it to the UHD list; until then UHD refuses it (one acceptance test).
4. **Upload bytes** = tiled samples x 4 x the stream's channels (its ports), per Provider call; justified by RM-39 (a stream is on one device), not by cross-device streams.
5. **Zero TX channels.** `replay: true` on a device with no TX channel gives that device no Replay share and no refusal. An RX-only binding with `replay: true` is accepted and behaves as a host radio (no new refusal, no Replay keys: `Description.replay = Some` iff `replay` and at least one TX channel). In a bundle, `repeat_max_samples` is the minimum over the devices that have TX channels. `plan_dram` returns a dedicated `NoChannels` for `tx + rx == 0` (not `PortsExceeded { needed: 0 }`); the description builder never takes `.min()` of an empty set.
6. **Stop bound.** The Replay Stop bound is exactly `W = T + N / rate`: no host `+5` samples. Two values are kept apart and asserted separately: the radiated payload is cut at the exclusive `s + W` (rounded up to the sample; the sample at the cut is absent), and the next booking's boundary `B`; in 8c-1 `B` is the same sample, so a future change shows in the test. A Stop before issue leaves no Stop region and no busy end; a Stop after issue radiates `[start, cut)`, not `[start, s + issue lead)`; the issue test is `start - issue_lead <= s` (see O3 for the tie) and is separate from `segment::handed_end`'s 32-sample held-repeat margin, which does not apply to Replay.
7. **Host radio values** `4_294_967_295 / 1` on both Providers; `ProviderTerms` and `terms()` deleted; the pure share function gives the Replay values; the 1b audit (3.5) fixes every test that read the old Mock values.

## 2. The pure functions (`crates/ezsdr-radio/src/replay.rs`)

| function | meaning |
|---|---|
| `plan_dram(mem_bytes, word_bytes, tx, rx, ports) -> Result<Dram, DramRefusal>` | ports before bytes (M5): `tx + rx == 0` -> `NoChannels`; `> ports` -> `PortsExceeded { needed, ports }` (F6); else the zero region at the top and `channels = tx + rx` equal shares truncated to a word; a zero region of half the memory or more, or a zero share, refuses. Shares: tx ports first, then rx (D9). |
| `Dram::max_repeat_samples()` | `share_bytes / 4`; align `word_bytes / 4 = 2` |
| `tile_samples(len, share_samples) -> Option<u64>` | M2: least `m` with `m * len >= 2 * 4096` samples, capped at the largest multiple of `len` within the share; `None` for `len == 0`, odd, `> share` |
| `upload_bytes(len, share_samples, channels) -> u64` | tiled x 4 x channels |
| `upload_ticks(terms, bytes, ratio_ns)` / `upload_ns(terms, bytes) -> i64` | `C + ceil(bytes * 10^9 / U)` in u128, saturating |
| `lead_ns(device_lead_ns, terms) -> i64` | `max(device_lead_ns, issue_lead)` |
| `start_floor_ticks(decided, stop_bound: Option<i64>, link_free_at: Option<i64>, lead_ticks, upload_ticks) -> i64` | `max(decided, stop_bound, link_free_at) + upload_ticks + lead_ticks`, saturating, then rounded up to the transmit lattice by the caller. The Stop bound and the earlier uploads precede this booking's upload; an already-cleared Stop (`bound <= decided`) adds nothing. `link_free_at` is O1 [OWNER PENDING: O1]; if the owner declines O1 the parameter and its tests are removed. The same value floors the late-policy decision and the placement. |
| `stop_window_ticks(t_ticks, n_samples, ratio) -> i64` | `W` via `x3xx::rx_span_ticks` |
| `sub_period_parts(len, samples_per_s: Rational) -> Option<Vec<Part>>` | `None` for `len == 0`, odd `len`, rate 0, or `W < k`; `k = ceil(len * den / num)`; `k = 1` -> `[0, len)`; else whole words, exact coverage, longer parts first (the first `W mod k` parts one word longer) |

Not in 8c-1: the lease feeder; a command-length function for periods under 1 s (8c-2b).

## 3. Test list

Expected numbers are hand-computed literals with the derivation in a comment; none is read from the function under test except `rp_12`. Refusal tests assert the dispatched Action id, the `COMMAND_REJECTED` kind and an actionable reason, the `rejected` row, no record, and that the next Action is served (RM-13).

### 3.1 Pure functions: `crates/ezsdr-radio/tests/replay.rs` (new)

| test | asserts | wrong implementation it fails |
|---|---|---|
| `rp_01_the_share_for_one_and_two_channels` | 1 GiB, word 8, tx 1: `268_427_264` samples (1 073 709 056 B), zero `[2^30 - 32768, 2^30)`; tx 2: `134_213_632` each at 0 and 536 854 528 | zero subtracted per share (134 209 536); zero at the bottom |
| `rp_02_no_share_overlaps_the_zero_region_for_every_port_and_channel_combination` | tx 0..=2, rx 0..=2, ports 2, memories 1/4/8 GiB: `Ok` iff `1 <= tx+rx <= 2`; regions word-aligned, inside, pairwise disjoint, zero last; a hypothetical 3-port 2^30 memory (truncated share) | off-by-one at a share end; rx not counted; wrong truncation |
| `rp_03_ports_before_bytes_and_no_channels` | tx 2 rx 1 on 2 ports -> `PortsExceeded { needed: 3, ports: 2 }`; tx 1 rx 1 two equal shares; tx 0 rx 0 -> `NoChannels` (not `PortsExceeded`) | counting tx only; bytes first; the misleading error |
| `rp_04_a_memory_too_small_for_the_zero_region_is_refused` | memory 65 536 B (zero = half) refused; 65 544 B accepted with one share of `32_776` B (4 097 words) | `>` for `>=`; zero share accepted |
| `rp_05_tiling_boundaries` | share 268_427_264: `2 -> 8192`, `8190 -> 16380`, `8192 -> 8192` (exact fit), `8194 -> 8194`, `4096 -> 8192`, `2730 -> 10920`, `len = share -> share`; share 12 000: `6000 -> 12000`; share 11 998: `6000 -> 6000`; share 10 000, `6000 -> 6000`; `0`, `3`, `share + 2` -> `None`. Sweep, even `len` in 2..=20 000: result `% len == 0`, even, `<= share`, `>= 8192` unless capped, least `m` | K in samples; `m` one too big; no cap; odd accepted |
| `rp_06_upload_bytes_are_tiled_bytes_of_every_port_of_the_stream` | `len 1000`: 1 channel 36 000 B, 2 channels 72 000 B; `len 2`: 32 768 B (not 8) | raw bytes; one port |
| `rp_07_the_upload_time_per_link_speed` | 10 GbE: 36 000 B -> `10_094_737` ns; 32 768 -> `10_086_232`; 65 536 -> `10_172_464`; `380_000_000` -> `1_010_000_000`; `380_000_001` -> `1_010_000_003`; 1 GiB -> `2_835_636_379`; 8 B -> `10_000_022`. 1 GbE: 36 000 -> `15_378_948`; 65 536 -> `15_689_853`; 1 GiB -> `11_317_545_516` | floor for ceil; C dropped; 1 GbE row with 10 GbE values; overflow wrap. This is the ceil-vs-floor killer (the Mock pairs are on the sample lattice) |
| `rp_08_the_lead_is_the_larger_of_the_device_and_the_issue_lead` | device 2 ms, issue 5 ms -> 5 ms; device 7 ms (synthetic) -> 7 ms | sum; device only; issue only |
| `rp_09_the_stop_window_follows_the_rate` | on a 1 GHz root `W = 10 ms + 74 752 / rate`: 1 MS/s `84_752_000`, 5 `24_950_400`, 10 `17_475_200`, 50 `11_495_040`, 200 `10_373_760`; grid rate `200e6/11` exactly `14_111_360` ns (integral on this root, no rounding claim); **fractional ratio `Rational(10,3)` ticks a sample, T = 10 000 000 ticks: `ceil(74 752 * 10 / 3) = 249_174` -> `10_249_174` (truncation gives `10_249_173`)**; each row >= its bench maximum (79.3/17.0/9.1/5.2/4.2 ms; 79.8 ms at 1 MS/s on 1 GbE), slack 5.45 ms at 1 MS/s; saturation | constant 10 ms; truncation instead of ceil; T or N dropped |
| `rp_10_start_floor_cases` (N6) | `decided = 0`, lead 5 ms, upload 10.094737 ms (36 000 B, 10 GbE): no Stop -> `15_094_737` ns; `B = 3 ms` -> `3 + 15.094737`; `B = 84.752 ms` -> `99_846_737`; `B <= decided` (cleared) -> unchanged; `B = decided` -> unchanged; with O1: `link_free_at = 20 ms` -> `20 + 15.094737`; saturation | `max(B, decided + lead + upload)`; lead omitted after the bound (Sol M1/Neon M1 sequence A); cleared Stop delaying |
| `rp_11_a_period_over_one_second_is_k_equal_parts` | 1 MS/s: `1_000_000` -> one part; `1_000_002` -> `500_002 + 500_000`; full 1-channel share at 200 MS/s (268 427 264, 1.342 s) -> two parts of `134_213_632`; 3 s at 1 MS/s -> 3 parts; **rate `200e6/6`, `len 100_000_000` (exactly 3 s): `33_333_334 + 33_333_334 + 33_333_332`**; guards: `len 0`, odd, rate 0, `W < k` -> `None`. Sweep: parts tile `[0, len)` exactly, whole words, lengths within one word, `k = ceil(period / 1 s)`, each part `<= 1 s + 1 word` and `>= period / k - 1 word` (not the exact 1 s / 0.5 s bounds) | 1 s parts plus a tail; a boundary inside a word; float `k` at exactly 1 s; exact duration bounds (false at `200e6/6`) |
| `rp_12_the_declared_values_are_the_decided_ones` | `replay_terms(10)`, `(1)`, `K`, zero 8192 samples equal the decision file's numbers; `s4a_x3xx_values_are_the_measured_ones` (`crates/ezsdr-radio/tests/channels.rs:902`) asserts `timing()` and `performance()` unchanged | a changed constant |

### 3.2 Vocabulary: `crates/ezsdr-radio/tests/channels.rs`, `radio_model.rs`, `measurement.rs`

| test | asserts | fails |
|---|---|---|
| `rm_28_the_replay_selector_key` | absent off; `true` -> `Layout::X3xx { replay: true }`; non-Bool/list refused naming `replay`; radio-wide | per-timekeeper reading |
| `rm_29_a_replay_description_declares_its_share_and_values` | tx 1: `268_427_264 / 2`; tx 2: `134_213_632`; two timekeepers with 1 and 2 tx channels -> the minimum; 10 GbE and 1 GbE terms (U, C, N, issue lead) in the tree and in `envelope()`; host: `4_294_967_295 / 1` and none of the four keys; `ideal` unchanged | first device's share; keys on host |
| `rm_29_zero_tx_layouts` | RX-only `replay: true`: no panic, host values, no Replay keys, no refusal; two devices with tx on one only: the min over devices with tx; `devices 2`, tx on neither: same as RX-only | `.min()` of an empty set; `PortsExceeded { needed: 0 }`; a new refusal |
| `rm_32_a_replay_radios_transmit_is_not_counted_and_its_receive_is` | Replay 10 GbE: two tx streams at 200 MS/s admitted by `violations`/`coerce`; same host refused; two rx at 200 refused on both; 1 GbE Replay: tx 2 x 200 admitted, rx over 25 MS/s refused | tx counted; both directions skipped |
| `rm_04_the_key_table_is_exactly_the_declared_one` (updated, `radio_model.rs:119`) | the four keys `int`, not coercible, `reject`, no class | drift |
| `rm_35_the_replay_keys_have_their_rules` | U `UpperBound`; C, N, issue lead `LowerBound`; `rm_35_every_profile_capability_has_one_rule_and_one_value` and `rm_35_rule_labels_match_the_declared_comparison_classes` run over a Replay description | a key without a rule; wrong direction |
| `rm_35_a_replay_record_covers_the_replay_keys_exactly` | a record with the four rows and the Replay repeat values accepted by a Replay description, refused by a host description (extra rows) and the reverse (missing rows); U 400e6 vs 380e6 "exceeds measured"; C, N, issue lead below measured "below measured" | coverage one-sided; swapped relation |
| `rm_22_late_radiated_and_the_device_cause_are_snake_case` + `rm_22_payloads_round_trip` (extended) | `late_radiated`, `device`; round trip; old values unchanged | wrong rename |
| `rm_20_schema_freeze` (`radio_model.rs:487`) | regenerated with `EZSDR_UPDATE_SCHEMAS=1` via rdev; diff reviewed, expected only `envelope.v1.json` (optional `replay` object), `time_error_payload.v1.json`, `tx_underflow_payload.v1.json`; no version bump | unintended change |

### 3.3 Mock: `crates/ezsdr-mock-radio/tests/mock_radio.rs`, one delimited section "8c-1 Replay radio"

Setup: `Harness::new("x3xx", [stream constraints], [("replay", true), ("link_gbps", [10])], ..)`, 1 MS/s (1 GHz root: 1000 ticks a sample) unless stated. Streams: one tx channel per stream (the layout has two). Waveform bytes from `Inputs`.

| sequence | test | asserts and how observed | wrong implementation |
|---|---|---|---|
| S1 | `mr_17_s1_a_replay_repeat_at_its_earliest_start_is_on_time` | `len 1000` (tiled 9000, 36 000 B, upload `10_094_737`, lead 5 ms; unrounded floor `decided + 15_094_737`, lattice `15_095_000`): at the floor on time, no `TIME_ERROR`, record target = floor; `floor - 1 sample` late (S2); `floor + 1 sample` on time at its own target; 1 GbE (`15_378_948 + 5 ms` -> `20_379_000`) | upload omitted (`+2 ms`); C omitted; device lead only (`12_095_000`); sum of leads (`17_095_000`); floor vs ceil on the lattice |
| S1 | `mr_17_s1_samples_are_the_waveform` | **non-constant waveform** (a tone with whole cycles per period such that the phase differs at the block boundary 2000 and at the wrap 1000): in channel mode the looped-back samples across a block boundary and across the original-period wrap equal the waveform (index `(k - start) mod len`), plus the existing record assertions (`blocks`, `samples`, `wraps`, `end`, contiguity) | zeros or a restart at each block boundary that keeps headers contiguous |
| S1 | `mr_17_s1_two_channels` | one stream with two channels, 100 000 samples (400 000 B per port, 800 000 B summed): upload `12_105_264` ns -> floor `17_105_264`, lattice `17_106_000`; `at = now + 16.5 ms` is late, the floor is on time; a one-channel stream's floor is `16_052_632` -> `16_053_000` | channels not multiplied in the Mock caller (1.05 ms looser here) |
| S2 | `mr_17_s2_a_replay_repeat_before_its_earliest_start_moves_or_drops` | `SendAsap` at `floor - 1 sample` (`15_094_000` ticks after the decision): moved to the lattice floor, one `TIME_ERROR { late, send_asap }` with `late_by = 737 ns` (shortfall against the unrounded floor) and `requested_target` the original `at`; `DropAndFlag` (Action): not transmitted, `TIME_ERROR { drop }`, a `rejected` row; untimed starts at the floor with no `TIME_ERROR` | refusing instead of moving; host lead for the decision but Replay lead for placement |
| S3 | `mr_16_s3_an_odd_repeat_on_a_replay_radio_is_refused` | length 1001: refused, event names the dispatched Action id, kind `tx_burst`, reason names the alignment (`2`); a host radio is not refused for alignment | alignment 1; missing id (Python would not raise) |
| S4 | `mr_16_s4_a_repeat_over_the_share_minus_the_zero_region_is_refused` | 1 channel: `268_427_266` refused **without bytes** (length gate before the bytes gate `lib.rs:1750` < `1755`), reason names the limit `268_427_264`; `268_427_264` passes the length gate (its refusal is the later bytes reason; a 2 GiB waveform is not built); 2 channels `134_213_634` refused / `134_213_632` passes; host radio passes at `300_000_000` | `>=` for `>`; old `268_435_456`; share not divided; zero not subtracted |
| S5 | `mr_16_s5_a_finite_burst_on_a_replay_radio_is_refused` | `repeat: false` refused before the length and bytes gates with the Action id and a reason naming repeat and Stop only; the same on a host radio recorded | send accepted; refusal after booking |
| S6 | `mr_16_s6_a_switch_on_a_replay_radio_is_refused` | with a Replay repeat playing, the switch mark is refused with the Replay reason (not "no repeat is playing"), id present; the first repeat's record unchanged; a host radio switches | wrong reason; switch allowed |
| S7a | `mr_25_s7a_a_stop_during_the_upload_cancels_with_no_radiation` | repeat for `now + 1 s`, Stop at `now + 1 ms` (the upload, 10.095 ms, is in progress): the cancellation row in `rejected`, no `COMMAND_REJECTED`, no record; channel-mode loopback silent through and well past the target (`now + 1.2 s`) | cancelling ready bookings but leaving the upload alive |
| S7b | `mr_25_s7b_rebooking_the_same_hash_pays_its_own_upload` | after S7a, the same waveform hash booked at `now + 2 ms`: floor `decided + 15_094_737` (lattice), not earlier (no stale reservation); [OWNER PENDING: O1] with O1 the cancelled upload frees the link, so the floor carries no delay from it | cached upload; stale link reservation |
| S7c | `mr_25_s7c_a_completed_upload_waiting_for_issue_is_cancelled_by_a_stop` | repeat for `now + 1 s`, Stop at `now + 100 ms`: cancelled, no radiation (the separate issue-edge case) | a window of `W` instead of the issue lead |
| Stop before issue | `mr_25_updateparameter_a_stop_before_issue_leaves_no_region_and_no_busy_end` | after S7a, `UpdateParameter` of a tx value and a new repeat right after the Stop are accepted (no region `[s, s + W)`, no busy end; RM-21) and the new repeat's floor has no Stop term; after a Stop that cuts a *radiating* Replay stream, an `UpdateParameter` at `s + W - 1 sample` is refused and at `s + W` accepted | `halt_at`/`Bookings::stop` creating a region for a cancelled booking (Neon M2B) |
| N4 | `mr_25_n4_the_issue_lead_decides_whether_a_stop_cancels` | repeat for `target`; Stop at `target - 5 ms - 1 sample`: cancelled; Stop at `target - 5 ms` [OWNER PENDING: O3: radiates, recommended] and at `target - 1 ms`: radiates `[target, cut)` as F5; the 32-sample held-repeat margin does not shift the edge (a Stop at `target - 5 ms - 20 samples` is cancelled and one at `target - 5 ms + 20 samples` radiates) | edge `<`/`<=`; `+32` from `handed_end`; `W` or device lead as the issue horizon |
| F5 | `mr_25_f5_a_stop_in_the_issue_window_radiates_from_at_to_the_cut` | Stop at `target - 3 ms` (1 MS/s): record `start = target`, `end == Stop`, `samples = 81_752` (`s + 84_752 us - target`); loopback: first sample at `target`, last radiated sample at `cut - 1`, **the sample at `cut = s + 84_752_000 ticks` is zero** (exclusive); the next booking's boundary `B` is a separate assertion equal to `cut` | the host `+5` in the payload; cut inclusive; cancelling (Mock looser); host window |
| F2 | `mr_25_f2_the_replay_stop_bound_follows_the_rate` | repeat playing at 1/5/10/50/200 MS/s, Stop at `s` (on the lattice); payload cut exclusive at `s + W` (`84_752_000`, `24_950_400`, `17_475_200`, `11_495_040`, `10_373_760` ns), `samples` hand-computed. **Probe `at` values (DropAndFlag repeat, 36 000 B, lead 5 ms, upload 10.094737 ms; floor `s + W + 15.094737 ms`, host-window floor `s + 10 ms + 5 samples + 15.094737 ms`)**: 1 MS/s `s + 50 ms` (floor 99.847 ms, host 25.100 ms) dropped; 5 MS/s `s + 30 ms` (40.045 / 25.096) dropped; 10 MS/s `s + 28 ms` (32.570 / 25.095) dropped; 50 MS/s `s + 26 ms` (26.590 / 25.095) dropped; 200 MS/s `s + 25.3 ms` (25.4685 / 25.0948) dropped; each also: `at = floor` on time, `floor - 1 sample` dropped; the same probe on a host radio is accepted per its own bound | window not rate-scaled; the old probe at `s + 10 ms + 5 samples` fails everything on upload alone (rev 1 flaw) |
| F2 | `mr_25_f2_two_streams_each_get_their_own_window` | `s0` at 1 MS/s and `s1` at 200 MS/s on one Replay radio, both playing, device Stop: `s0` cuts at `s + 84.752 ms`, `s1` at `s + 10.374 ms`, in either stream order | a stream-agnostic `tx_window()` reading one stream's rate (Neon M4B) |
| overflow | `mr_25_a_replay_stop_whose_bound_does_not_fit_the_clock_is_refused` (adapts `mock_radio.rs:2018`) | a Replay radio at 1 MS/s, `s = i64::MAX - 20 ms`: the host window (10 ms) would fit, `W = 84.752 ms` overflows: refused with its Action id and `MR-25: the Stop's bound overflows`, the Run goes on; the existing host case still passes | stale host-window overflow check |
| N6a | `mr_16_n6a_a_repeat_after_a_stop_waits_for_the_bound_then_the_upload_then_the_lead` | Stop at `s`, `B = s + 84_752_000`; immediate `SendAsap` repeat (36 000 B): floor `B + 15_094_737` -> lattice `B + 15_095_000`; `at = floor - 1 sample` moves with `TIME_ERROR`; `at = floor` on time | omitting the lead (accepts `B + upload`, 5 ms too early; Neon sequence A); `max(B, ..)` |
| N6b | `mr_16_n6b_an_at_between_the_bound_and_the_floor_follows_its_late_policy` | `at = 90 ms` after `s = 0` (between `B = 84.752 ms` and the floor `99.847 ms`): `SendAsap` moves to the floor with `TIME_ERROR { send_asap }`; `DropAndFlag` is dropped with `TIME_ERROR { drop }`; neither is accepted on time (the floor applies to the late decision, not only to placement; Neon sequence B) | the floor applied to placement only |
| N6c | `mr_16_n6c_a_cleared_stop_adds_nothing` | Stop long before `decided` (`B <= decided`) and a Stop that cancelled only unissued bookings: the next floor is `decided + 15_094_737` | the Stop term applied unconditionally |
| O1 | `mr_16_o1_uploads_on_one_device_link_are_serialized` [OWNER PENDING: O1] | 1 GbE, two single-port 8 MiB repeats (streams `s0`, `s1`, both on the device's one link) for the same target: first floor `decided + C + upload + 5 ms`; the second floor adds the first's upload (moves or drops by its policy); the same two on different devices of a `devices: 2` bundle are independent; a cancelled first frees the link | each booking spending the link's whole bandwidth (Sol M2) |
| F3 | `mr_16_f3_a_two_sample_repeat_is_uploaded_as_its_tiling` | 200 MS/s, `len 2`: tiled 8192 samples, 32 768 B, upload `10_086_232` ns; the pair `floor - 1 sample` late / `floor` on time at 5 ns a sample; raw vs tiled differ by 17 242 samples (`3_017_247 - 3_000_005`) | bytes before tiling |
| N5 | `mr_16_n5_a_period_over_one_second_is_accepted_and_has_no_lease` | 1 MS/s, `len 1_000_002`: not refused, floor uses the untiled bytes (`m = 1`), `wraps` and contiguity after a Stop at 2.5 s, no event but the start's | a Mock that refuses over 1 s or models starvation |
| RM-32 | `mr_06_a_replay_radio_admits_two_200_msps_transmit_streams` | `coerce` and `prepare`: two tx streams at 200 MS/s on 10 GbE accepted on a Replay radio, refused with `replay` off; two rx at 200 refused in both | RM-32 applied to Replay tx; to rx too little |
| MR-3 | `mr_03_profile_values_reach_the_capabilities_and_the_envelope_section` (updated, `mock_radio.rs:694`, `:724-725`) | host `x3xx` `4_294_967_295 / 1` and no Replay key; Replay on: the four keys and values in capabilities and the `envelope` section; `ideal` unchanged | stale expectation |
| MR-2 | `mr_02_the_replay_key_is_read_and_refused_where_it_does_not_apply` | `true/false` accepted on `x3xx`; a string refused `MR-2:`; `ideal` refuses; `devices: 2` with `replay` is one Replay radio (min share) | `ideal` accepting |
| MR-2 | `mr_02_replay_with_no_transmit_channel_is_accepted_and_behaves_as_a_host_radio` | RX-only `replay: true` accepted, receive unchanged, host capabilities | a new refusal; a panic |
| MR-32 | `mr_32_a_replay_repeat_radiates_through_the_rate_scaled_stop_window` | channel mode at 5 MS/s: last radiated sample `s + 24_950_400 ns - 1`, the sample at the cut zero | cut inclusive; host window |

Sequences not in 8c-1: S8-S16, F1, F4, F7, N1-N3 are 8c-2a/2b; F5/F2 parity 8c-2c. F6 is covered by `rp_03` only (no 8c layout reaches `PortsExceeded`: at most two tx channels a timekeeper, receive counted 0 until D9); the unreachable error arm gets no mutation row.

### 3.4 Python and acceptance

- **Python** `python/tests/test_easy_api.py`: `test_ea_16_a_replay_refusal_raises_rejected` runs a Session on a Mock `x3xx` binding with `replay` (the implementer finds the profile idiom in the file) and asserts that an odd-length `repeat` raises `Rejected` with the reason's alignment text, and that `switch` on a playing Replay stream raises `Rejected`; a Python mutation row (id in `mutations.json`'s `python` form) removes the id from the event. Observes the whole path including `refused()` in the server.
- `d3_the_two_providers_share_every_comparable_value` (renamed from `..._but_the_repeat_pair`, `crates/ezsdr-acceptance/tests/x3xx.rs:250`; module doc `:3-4` edited): `differing` empty for the four selectors; one Replay selector added (pins equal key sets only: real parity is 8c-2c). Its name in RM-35's `*Test:*` list (`design/07-radio-model.md:366`) is updated.
- `d3_the_uhd_module_refuses_the_replay_key_until_it_carries_it`: `UhdRadio::from_binding` with `replay` -> `Rejected` naming the key (replaced in 8c-2b).
- `measurement_fixture_files_enforce_provider_specific_rejections` (`crates/ezsdr-acceptance/tests/measurements.rs:88`): the `uhd-only-rejects.json` case has no instance left; delete the fixture, count 2.

### 3.5 Audit (AGENTS §9) — all fixed in sub-step 8c-1b unless marked

Method: `git grep -n "repeat_max_samples\|repeat_align_samples\|tx_in_flight_ns\|x3xx::timing\|x3xx::performance\|tx_bytes_per_s\|rx_bytes_per_s\|ProviderTerms" -- crates plan/maintenance/tools/mutations.json`.

| test | expectation | verdict |
|---|---|---|
| `crates/ezsdr-acceptance/tests/x3xx.rs:250` parity | differing = repeat pair (`:272`) | to fix |
| `crates/ezsdr-acceptance/tests/measurements.rs:88` and `uhd-only-rejects.json:24` | Mock accepts 300 000 000 | to fix |
| `crates/ezsdr-radio/tests/measurement.rs:23,27,76-77,100-106,154,500-505,550-551` | `:100-106` asserts `repeat_align_samples` measured `2.0` is clear: false at host align 1 | to fix |
| `crates/ezsdr-radio/measurements/2026-11-30-*.json` (three archived host records, run by `measurement_files_compare_against_mock_and_uhd_descriptions`) | repeat max/align rows against both descriptions | cannot tell until run: expected still right (host values equal the UHD's); verified by the 1b run |
| `crates/ezsdr-radio/tests/channels.rs:48` | `terms()` | to fix |
| `crates/ezsdr-mock-radio/tests/mock_radio.rs:724-725`, `mock_layout.rs:474`, **`mock_radio.rs:1226-1261` `mr_16_burst_refusals`** (odd 1-sample and 268 435 458-sample repeat refused on host `x3xx`) | the old Mock limits | to fix (moved from 1c to 1b) |
| mutation rows `S4A-07`, `S4A-08` (`plan/maintenance/tools/mutations.json`, filter the renamed parity test, `profile.rs` files) | the deleted terms | retire (their targets no longer exist); the replacement rows are RP1-17 |
| `crates/ezsdr-radio-uhd/tests/fake.rs:965-979,991-1004` | UHD values, `tx_in_flight_ns` 10 ms | still right (UHD description has `replay: None`; `TimingEnvelope`/`PerformanceEnvelope` unchanged) |
| `crates/ezsdr-radio-uhd/tests/hardware.rs:711,2452,2502-2509`, `tests/common/mod.rs:1490-1491`, `tests/common/iii.rs:1107`, `src/provider/tx.rs` window overrides | host window 10 ms, host rx limit | still right; hardware target compiled with `cargo test -p ezsdr-radio-uhd --features uhd --no-run` through rdev because it calls the changed `description(..)` helper (`tests/common/measurement.rs:134`) |
| `crates/ezsdr-radio-uhd/tests/common/measurement.rs:5406-5418` | structural rejection of a `0.0` alignment | still right (only `description(..)` loses `terms`) |
| `#[ignore]` hardware tests booking host repeats | UHD limit | still right; no hardware test added, so AGENTS §9's FakeDevice-rehearsal rule is not engaged |

## 4. Mutation rows (ids `RP1-nn`; Rust token anchors, other files exact substrings; run only by `remote_mutate.py`; per-sub-step lists from `impact_rows.py --base`)

| id | file | behaviour mutated | killer |
|---|---|---|---|
| RP1-01 | `replay.rs` plan_dram | zero at bottom / not subtracted | `rp_01`, `rp_02` |
| RP1-02 | same | `tx + rx` -> `tx` | `rp_02`, `rp_03` |
| RP1-03 | same | ports `>` -> `>=`; `NoChannels` -> `PortsExceeded` | `rp_03` |
| RP1-04 | same | no word truncation | `rp_02` |
| RP1-05 | tile | ceil -> floor; cap removed; K words -> samples | `rp_05` |
| RP1-06 | tile | odd/zero/over-share accepted | `rp_05` |
| RP1-07 | upload_bytes | channels not multiplied; raw bytes | `rp_06`, `mr_16_f3`, `mr_17_s1_two_channels` |
| RP1-08 | upload_ns | ceil -> floor; C dropped | `rp_07`, `mr_17_s1` |
| RP1-09 | lead_ns | `max` -> `+`; issue lead dropped | `rp_08`, `mr_17_s1` |
| RP1-10 | stop_window | N or T dropped; truncation | `rp_09`, `mr_25_f2` |
| RP1-11 | sub_period_parts | `>` -> `>=` at 1 s; remainder order; guards | `rp_11` |
| RP1-12 | `x3xx.rs` replay_terms | each constant (one row each) | `rp_12` |
| RP1-13 | `channels.rs` violations | skip the tx sum for a host radio / for rx | `rm_32_*`, `mr_06_*` |
| RP1-14 | `channels.rs` capabilities, `measurement.rs` profile_value | Replay keys on a host radio / absent on a Replay radio | `rm_29_*`, `rm_35_a_replay_record_*` |
| RP1-15 | `measurement.rs` rule | U `UpperBound` -> `LowerBound`; C, N, issue lead -> `UpperBound` | `rm_35_the_replay_keys_have_their_rules` |
| RP1-16 | `channels.rs` zero-TX | empty `.min()`; zero-TX refused | `rm_29_zero_tx_layouts`, `mr_02_replay_with_no_transmit_channel_*` |
| RP1-17 | `channels.rs` host repeat constants | `4_294_967_295`, `1` | `mr_03`, `fake.rs:968-969`, parity |
| RP1-18 | Mock refusals | Replay `send` / switch check removed; moved after the length gate; the id dropped from the event | `mr_16_s5`, `mr_16_s6`, Python test |
| RP1-19 | Mock lead | Replay lead -> device lead (decision) / (placement) | `mr_17_s1`, `mr_17_s2` |
| RP1-20 | Mock window | per-stream window -> `tx_in_flight_ns`; reading stream 0's rate for all | `mr_25_f2`, `mr_25_f2_two_streams`, overflow |
| RP1-21 | Mock issue edge | `<`/`<=`; `+32` margin on Replay; issue horizon = W | `mr_25_n4`, `mr_25_f5`, `mr_25_s7c` |
| RP1-22 | `start_floor_ticks` | lead omitted after the bound; `max(B, ..)`; cleared Stop delays | `rp_10`, `mr_16_n6a`, `mr_16_n6c` |
| RP1-23 | Mock decision | the floor applied to placement only | `mr_16_n6b` |
| RP1-24 | Mock Stop | a region or busy end left for a cancelled booking | `mr_25_updateparameter_*` |
| RP1-25 | Mock payload cut | `+5` in the payload; cut inclusive | `mr_25_f5`, `mr_32_*` |
| RP1-26 | Mock caller | `channels` -> `1` in `upload_bytes` | `mr_17_s1_two_channels` |
| RP1-27 | Mock S7 | cancel ready bookings but not an upload in progress; cached reservation | `mr_25_s7a`, `mr_25_s7b` |
| RP1-28 | Mock link [OWNER PENDING: O1] | `link_free_at` ignored; a cancelled upload keeps the link | `mr_16_o1_*`, `rp_10` |
| RP1-29 | `lib.rs` payload enums | rename `late_radiated` / `device` | `rm_22_late_radiated_*` |
| RP1-30 | Mock selector | `replay` allowed on `ideal`; non-Bool accepted | `mr_02_*` |
| RP1-P1 | `python/ezsdr/*.py` or server `refused` matching | the Replay refusal swallowed | the Python test |

Equivalent, no row: the unreachable `PortsExceeded` arm in `from_selector_with`.

## 5. Spec texts and the `*Test:*` line each names

New ids `RM-40` (the Replay radio's pure functions and values) and `MR-43` (the Mock's Replay radio). Format DA-1; `rules.py --base 40a6873b` at each sub-step.

| spec / rule (line at `40a6873b`) | change | test named |
|---|---|---|
| 07 RM-4 (`:62-76`) | four key rows | `rm_04_...` |
| 07 RM-6 (`:87`) | "five `radio.timing.*`" and, on a Replay radio, two more (`tx_stop_held_samples` a sample count; `tx_issue_lead_ns`); the "in nanoseconds" wording amended | `rm_29_a_replay_description_*`, `mr_03_*` |
| 07 RM-7 (`:90`) | three `radio.perf.*` and two more on a Replay radio; its admission sentence defers to RM-32 (no longer states a TX sum itself) | same, `rm_32_*` |
| 07 RM-11 (`:122-135`), RM-22 | `TX_UNDERFLOW.cause "device"`, `TIME_ERROR.outcome "late_radiated"`; the Mock emits neither (KL-16) | `rm_22_late_radiated_*` |
| 07 RM-13 (`:145`) | a Replay radio refuses `repeat: false` and the switch mark with the Action id; repeat limits are its share | `mr_16_s3`-`s6` |
| 07 RM-14 (`:161`), RM-15 (`:165`) | earliest start = `max(decided, Stop bound, link_free_at) + upload + max(device lead, issue lead)` on the transmit lattice; floors the late decision and the placement; an untimed repeat takes it; upload lateness goes to the late policy, overlap refusals unchanged | `rp_07`-`rp_10`, `mr_17_s1`, `s2`, `mr_16_n6a-c`, `mr_16_o1_*` |
| 07 RM-16 (`:178`) | Replay: window `tx_in_flight_ns + N / rate`; payload cut exclusive at `s + W`; a held repeat issues at `start - issue_lead`; a Stop before issue leaves no region and no busy end; after issue radiates `[start, cut)`; RM-21's refusal covers `(s, s + W)` | `rp_09`, `mr_25_s7a-c`, `mr_25_n4`, `mr_25_f5`, `mr_25_f2`, `mr_25_updateparameter_*`, `mr_25_overflow` |
| 07 RM-20 (`:225`) | envelope's optional `replay` object | `rm_20_schema_freeze` |
| 07 RM-28 (`:307`) | `replay` (Bool, radio-wide, default off, refused on `ideal`; zero-TX devices have no share, no refusal) | `rm_28_the_replay_selector_key`, `rm_29_zero_tx_layouts` |
| 07 RM-29 (`:319`) | "six `radio.timing.*`" -> five (+ Replay's); Replay values | `rm_29_*` |
| 07 RM-32 (`:342`) | a Replay radio's tx direction not summed; rx is | `rm_32_*`, `mr_06_*` |
| 07 RM-35 (`:350-366`) | table: U `UpperBound`; C, N, issue lead `LowerBound`; the renamed parity test in the `*Test:*` list | `rm_35_*` |
| 07 RM-37 (`:369`) | a Replay radio refuses a switch | `mr_16_s6` |
| 07 RM-40 (new) | the pure functions of section 2 with values and bench conditions | `rp_01`-`rp_12` |
| 09 MR-2 (`:30`) | `replay` key | `mr_02_*` |
| 09 MR-3 (`:49-60`) | `repeat_*`: both profiles' host `4 294 967 295 / 1`; Replay share; rows for U, C, N, issue lead with their bench conditions (X300 #1, OBX slot A, one port, lease 1 s x 2, 10 GbE; 1 GbE 2026-12-08; two ports for W, UBX, two boards, 200 MS/s issue lead not measured); the "design 33 D5 terms" sentence removed | `mr_03_*` |
| 09 MR-16 (`:139`), MR-17 (`:147`) | Replay refusals; Replay earliest start; no lease, no `TX_UNDERFLOW` | `mr_16_s3`-`s6`, `mr_17_*`, `mr_16_n5_*` |
| 09 MR-25 (`:175`) | rate-scaled window, exclusive cut, issue-lead hand-over, no region before issue | `mr_25_*` |
| 09 MR-32 (`:203`) | channel mode radiates to the exclusive cut | `mr_32_a_replay_*` |
| 09 MR-42 (`:230`) | a Replay radio refuses the switch | `mr_16_s6` |
| 09 MR-43 (new) | the Mock's Replay radio: selector, refusals, upload floor, link serialization [OWNER PENDING: O1], Stop | the tests above |
| 16 EA-16 (`:114`, `:125-129`) | one sentence: on a Replay radio an odd length, a waveform over the share, a finite burst and `switch` are `Rejected`; the `use switch` advice of `repeat` (a second repeat on a playing stream) and the post-Stop promise ("without `at` it starts at the end of the Stop's region") are amended for Replay: the start is the floor of RM-14 | the Python test of 3.4 |
| `KNOWN_LIMITATIONS.md` KL-16 | edited **in 8c-1b** with the value change: the repeats clause and its workaround removed (both Providers take 4 294 967 295 / 1 on a host radio); added later in 1c/1d: the Mock's Replay radio has no lease, starvation, DRAM underflow, `late_radiated`, `device` | none |

No SC-29, UR-* or KL-57 text lands in 8c-1 (8c-2b).

## 6. Self-review checklist additions

Every sequence has its test and its row; "only/all" claims searched (`repeat_max_samples`, `tx_in_flight_ns`, `ProviderTerms`, `tx_window(`, `handed_end`, `link_free_at`); `design/` texts made false listed; literals hand-computed; schema diff as in 3.2; no version bump or `SCHEMA_CHANGELOG`; `cargo fmt --all`; rows still anchor once after formatting; the host-radio stop/join/switch tests (`mr_25_*`, `mr_16_s8..`, `rm_15_*`) stay green and untouched, since the Replay changes sit in `staging.rs` and `lib.rs` (Sol's risk note).

## 7. Sub-steps (each leaves the tree green; builds through rdev; `--features uhd --no-run` in 1b)

- **8c-1a: pure functions** (about 400 + 550). `replay.rs`, `x3xx::replay_terms`, `tests/replay.rs`, RM-40. No consumer. Rows RP1-01..12.
- **8c-1b: Vocabulary and every consumer, host side complete** (about 450 + 700). `Layout::X3xx.replay` and reader; `Description` without `ProviderTerms`, `replay: Option<ReplayTerms>`, zero-TX rule, conditional capabilities, envelope object, RM-32; the four keys and `rule()`; payload values; schema regeneration; `ProviderTerms` removed from Mock/UHD/tests; host repeat `4_294_967_295 / 1`; **the whole 3.5 audit** (`mr_16_burst_refusals`, `mock_radio.rs:724-725`, `mock_layout.rs:474`, the measurement fixtures, `S4A-07/08` retired, archived records run); the UHD-refuses-`replay` test; KL-16 host part; RM-4/6/7/11/20/22/28/29/32/35. The Mock does not accept `replay` yet. Rows RP1-13..17, 29. `cargo test` of `ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-radio-uhd`, `ezsdr-acceptance` and the `--features uhd --no-run` hardware compile close it.
- **8c-1c: the Mock Replay radio** (about 600 + 1 100; two implementer sittings, a self-review after each, one local commit). Sitting 1: selector enabled, refusals S3-S6, upload floor with the Stop term (S1, S2, F3, N5, N6a-c, two channels, O1 serialization). Sitting 2: per-stream window, issue-lead hand-over, S7a-c, N4, F5, F2, overflow, `UpdateParameter` cases, MR-32, the Python test. The selector is accepted from sitting 1 only inside the work branch; no commit leaves the branch between the sittings. Specs RM-13/14/15/16/37, MR-2/3/16/17/25/32/42/43, EA-16, KL-16 (Mock part). Rows RP1-18..28, 30, P1. After 8c-1c: the full mutation lists once, then the closing review steps (AGENTS §9 steps 5-6).

## 8. What this plan did not verify (INFERRED)

- That `Bookings`/`segment::handed_end` can be bypassed for a Replay stream (issue edge without the `+32`, no region for a cancelled booking) without a new `TxBook` field. If a field is needed the implementer reports it before coding (`mech:stream-lifecycle-scattered`).
- That `LatePolicy::decide` can be fed `decided' = max(decided, B)` and `lead' = max(dev, issue) + upload` without changing its signature (otherwise a Replay-specific decide wrapper in the Mock).
- That the harness root (1 GHz) keeps 1/5/10/50/200 MS/s at 1000/200/100/20/5 ticks a sample (integers).
- The Python profile idiom for a `replay` binding and the Python mutation-row form.
- Probe `tile_samples`/`plan_regions` were read from `work/8c`; the Rust port is mine. Two-device (bundle) behaviour beyond the min-share and the independent-link test is not measured.

## 9. Decided by the orchestrator (recorded; no owner question)

Floor formula and late-decision coverage; Replay Stop bound exactly W with an exclusive cut; Stop wiring (no region or busy end before issue; issue test separate from `handed_end`); S7 and F2 forms; per-stream W and stream-port upload sum; zero-TX rule; N5 parts oracle; S1 content; refusal/Action-id and Python path; issue lead as a declared timing key with `LowerBound`; sub-step staging; the arithmetic corrections; Q4-Q5 and Q7-Q10 as in rev 1; K = 4096 provisional.

## 10. O2 proposal for the owner: published key names and where the Replay terms appear

**Keys** (all `int`, instance-wide, not coercible, `reject`, no update class; declared in the RM-4 table; present on a device node's capabilities only on a Replay radio):

| key | meaning | RM-35 | value (10 GbE / 1 GbE) | unit |
|---|---|---|---|---|
| `radio.perf.tx_upload_bytes_per_s` | the rate at which a repeat's waveform reaches the device memory | `UpperBound` (declared <= measured) | `380000000` / `95000000` | bytes per second |
| `radio.perf.tx_upload_fixed_ns` | the fixed part of one upload | `LowerBound` | `10000000` / `15000000` | ns |
| `radio.timing.tx_stop_held_samples` | samples the device still radiates after a Stop, its zero play included; the Stop window is `radio.timing.tx_in_flight_ns + N / rate` | `LowerBound` | `74752` / `74752` | samples (the one non-ns timing key; RM-6's wording says so) |
| `radio.timing.tx_issue_lead_ns` | how long before a repeat's start the Provider issues the play command | `LowerBound` | `5000000` / `5000000` | ns |

`radio.timing.tx_in_flight_ns` (10 ms) is the T of the window and does not change. Names follow the existing `radio.perf.tx_bytes_per_s` and `radio.timing.tx_in_flight_ns` pattern.

**Envelope / Manifest shape.** `radio.device`'s capabilities carry the four keys as `One(Int)` (what a Spec constraint or the matcher reads). The Provider's `envelope` section (`RadioEnvelope`, RM-20) gains one optional object, written only for a Replay radio, so a host radio's Manifest is byte-identical to today's:

```json
{
  "profile": { "name": "x3xx", "version": "0.1.0" },
  "timing": { "min_timed_command_lead_ns": 5000000, "startup_latency_ns": 2000000000,
              "overflow_restart_gap_ns": 140000000, "rx_start_lead_ns": 10000000, "tx_in_flight_ns": 10000000 },
  "performance": { "rx_bytes_per_s": 800000000, "tx_bytes_per_s": 800000000, "wire_bytes_per_sample": 4 },
  "replay": { "tx_upload_bytes_per_s": 380000000, "tx_upload_fixed_ns": 10000000,
              "tx_stop_held_samples": 74752, "tx_issue_lead_ns": 5000000 }
}
```

The binding profile records `replay: true` in the selector as it records `link_gbps`. The `replay` object's field names equal the key names without the `radio.perf.`/`radio.timing.` prefix, so one table maps key to field. Per-repeat Manifest rows (hash, tiled bytes, upload time, issue tick, end reason) are 8c-2b.

**Alternatives rejected.** (a) Fields inside `timing` and `performance` (every `TimingEnvelope`/`PerformanceEnvelope` literal and every host record would change; an absent value cannot be told from 0). (b) Always-declared keys with 0 on a host radio (false claim; archived records and fixtures all gain rows). (c) Issue lead as a constant outside the Vocabulary (rev 1; the decision log makes it a declared timing value, and it moves both the earliest start and the Stop cancel/radiate edge). (d) C in `timing` (forces `x3xx::timing(link)` through about 40 callers).

**If the owner prefers other names**, only the strings in `keys`, the `radio_keys()` table, the spec rows and the envelope field names change; no test logic does.

## 11. Owner items

- **O1 [OWNER PENDING: O1]: two repeat bookings on one device link.** Recommendation: uploads on one device link are serialized in booking order; a booking's earliest start counts every upload booked before it on that link and not yet finished; a cancelled booking frees the link; different devices of a bundle are independent. Test: `mr_16_o1_*`, `rp_10` (the `link_free_at` case), row RP1-28; spec RM-14/15 and MR-43 text. If the owner declines: delete the `link_free_at` parameter, `mr_16_o1_*`, the O1 line in `mr_25_s7b`, RP1-28; the Mock then lets two bookings each spend the full link (Sol's counterexample: 1 GbE, two 64 MiB repeats for one target at about 726 ms, both on time, whereas the bench trial took 1.267 s) and KL-16/KL-57 must say so.
- **O2 [OWNER PENDING: O2]:** section 10.
- **O3 [OWNER PENDING: O3]: a Stop exactly at the issue instant.** Recommendation: it radiates (the command is issued at `start - issue_lead`, so a Stop at that instant is after the issue), recorded like F5. Test `mr_25_n4` at `target - 5 ms`; the opposite choice flips that one assertion and row RP1-21's edge; MR-25 states the tie either way.
