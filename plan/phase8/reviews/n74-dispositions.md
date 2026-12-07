# #74 — dispositions of every review finding

S1: Terra's sub-step review (`terra-s1.md`) found one major — each slice function tested with unequal lengths in one direction only — adopted: both directions tested for both functions (row run `mutate-s1.log`). Everything after S1 is below, in step order.

---

## #74 S2 — test-plan review dispositions (Sol 6.2 high, `sol-s2-plan.md`)

All decided by the orchestrator (internal test shape; AGENTS §9 "What the owner decides"). The owner decides only A3 (RM-38 text, asked 2026-12-05).
These amendments bind together with `test-plan-s2.md`; where they differ, this file wins.

| # | Finding | Disposition |
|---|---|---|
| M1 | S2a removes the anchors of P64, P336 and renames the RM-38 tests, so S2a's rows fail | **Adopted.** Each sub-step retargets every existing row whose anchor, test filter or test name it changes, in that sub-step (not S2c). S2a step 0: grep `mutations.json` for every anchor and `test`/`test_bin` filter on the lines and test names S2a touches (at least `format!("rx{k}")`, `rx_port(*k) == port`, `rx_link::refusal`, `links[k]`, `self.rx[k].links`, `_ports_only_link`), list them, and retarget them with the code; `anchor.py` (through `rules.py`) passes at each sub-step's commit. |
| M2 | sc16-only stream: restart via `start_rx` after `Stop` not covered; declared vs registered clock confused | **Adopted** (real: Mock `tune` returns early on `self.rx[k].links.is_empty()`, `lib.rs:1062`). New test on each Provider: sc16-only stream, a block, `Stop`, booked `start_rx` → blocks after the restart carry the restarted segment's values (Mock: the tuned value/phase of the new segment; UHD: the streamer reopened and codes from the device after the restart) and a new clock registration. T1c/T5c: a configured stream with no links has a declared handle and **zero** registrations; a linked view's stream registers. Every `links.is_empty()` / `linked` site on both Providers is listed in the S2a report (search shown) and each reads `linked(k)` across views. |
| M3 | exact `host_bytes().len()` oracle wrong for pooled slots larger than the block | **Adopted.** Assert the logical payload prefix (`len·channels·bps` bytes) and the artifact's exact length; `host_bytes().len() >= len·channels·bps`. To kill a wrong bytes-per-sample (`BPS`) row, the block must fail `SampleBlock::new_host`'s size check or the payload compare: use a case where the slot is exactly sized (first block of a fresh pool) on each Provider, and assert the decoded codes, not only the length. |
| M4 | UHD lookup and pool mutants survive (route `rx1_sc16` into a cf32 list; shared/unlinked UHD pool) | **Adopted.** T5c asserts the sc16 header contract and decodes the payload independently (codes, not length). Add UHD pool observations like Mock 1d (a `#[cfg(test)]` accessor on the UHD Core's per-view pool): only cf32, only sc16, both; the unlinked view's pool has 0 slots. |
| M5 | conversion tests miss per-subscriber D; Mock `Q(D(q))` runs D on raw-only runs; 400/5 examples don't separate f32/f64 rounding | **Adopted, claim narrowed.** (a) The Mock keeps the code from receive Q until view construction: `on_wire` is split so the RX path yields the i16 code; the sc16 view copies it, the cf32 view is `D(code)`, and D runs only when the cf32 view is linked (no `Q(D(q))` round trip). (b) The identity test (1g) is claimed only for "one block per view, shared by its links" (duplicate block construction); a per-link D that is discarded is a cost, not observable, and no row claims it. (c) The f64-rounding row uses S5's 1 372-code, +6 dB tie fixture (`mock_channel.rs:1756`) with both views linked. |
| M6 | multi-channel fixtures hide routing faults | **Adopted.** Mock 5b: an explicit layout whose streams are occupied as assigned; check each occupied stream and the empty one (no blocks, no registration). UHD 5c/5e: feed distinct code vectors per channel (FakeDevice script per channel), so a channel swap fails. |
| M7 | capture: gap cause not asserted; S3 capture helper stops at first completion; `ci16_le` checkable already | **Adopted.** 6b asserts each artifact's gap **cause** (`Overflow`, not `LinkDrop`) and loss, not only first/len. Any helper waiting on captures waits for **both** named outputs. 6a checks the SigMF `core:datatype` `ci16_le` and a two-channel sample-interleaved byte oracle (the Sink writer is existing code, `sink-capture/src/lib.rs:418`; this asserts S2's feed into it, not a new format). |
| M8 | two zero captures pass the hardware verdict | **Adopted.** `TwoViewReport` gains `nonzero` (at least one nonzero component in the sc16 capture); PASS requires it. The pure boundary tests go through the real comparison function on synthetic captures (missing bytes, changed continuity, all-zero), not hand-built reports only. |
| m1 | T3 needs a common observation window across Providers | **Adopted.** Compare complete headers within each Provider; across Providers compare at a common cut or through the expected jump fields, as the existing parity helper does. |
| m2 | SC-3 admission-bypass mutant missing | **Adopted.** Add a row that bypasses the Kernel's contract check for the sc16/cf32 pair with 4b as its killer; keep the tree-contract row. |

Plan §7 design choices A1, A2, A4, A6 (as amended by M5a), A7, A9, T7 receive-only, and §7.10 are **accepted by the orchestrator**.
Not re-reviewed by Sol; a single narrow re-check (Opus high) of these amendments against `sol-s2-plan.md` precedes S2a (AGENTS §9 step 3).

## Re-check (Opus high, 2026-12-05) — amendments to the amendments

| # | Finding | Disposition |
|---|---|---|
| R1 (Major) | M2 "UHD: the streamer reopened" fails on correct code: the streamer opens once at arm (`mod.rs:752`); a restart is an `rx_start` on the open streamer (`rx.rs:477, 621`; `mod.rs:3046` pins rx_open 1, rx_close 0) | **Adopted.** UHD restart test asserts a second `rx_start` at the restart origin, a second clock registration, and device codes after T on the sc16 link; `rx_open` stays 1. |
| R2 (Major) | M3 "first block of a fresh pool is exactly sized" is false (`HostPool::fill` reuses a full slot, `hostmem/src/lib.rs:43-44`; Mock slot `block_len·2·ch·8`, `lib.rs:1445`), so Mock `N74S2-BPS` survives | **Adopted.** The Mock sc16 pool mirrors the cf32 sizing (`block_len·2·ch·4`); the Mock BPS row is killed by a jittered block longer than the slot (`lib.rs:595-597`) or any case where an 8-B/sample buffer exceeds the slot, so `new_host(..,8)` fails SC-10a; the implementer shows the case. UHD: the killer uses n > block_len/2 so the 8-B mutant overflows the slot (`rx.rs:153`). Test 1d drops the slot-size assertion (unobservable: `HostPool` exposes only `slots()`); slot counts stay. |
| R3 (Minor) | M1 seed grep list incomplete | **Adopted.** Add `core.links(` (P461, P475, N126-U17), `write_cf32(buffer, n, c, i, dequantize` (T43, T45), `stat("rx_blocks"` (N126-U09), and the S5 rows on `on_wire`/`(cre, cim)` (N74S5-RXQ, -RXQ-F64, -RXQ-IM): M5a moves them, so they are retargeted to the code-keeping RX path, same behaviour mutated (plan §4's "N74S5 rows untouched" is withdrawn). |
| R4 (Minor) | M4 UHD pool lives in `Rx` (`rx.rs:132, 153, 492`) | **Adopted.** The `#[cfg(test)]` accessor goes on `Rx`; no pool moves into `Core`. |
| R5 (Minor) | M6 FakeDevice has no per-channel receive script (`device.rs:1629-1648`) | **Adopted.** Distinct per-channel vectors through a per-channel TX loopback in `fake.rs` (exercises the streamer's channel routing); `rx.receive` injection only for the `rx.rs` unit tests. |
| R6 (Minor) | M7 cause is `GapCause::OverflowRestart` (`continuity.rs:27`), not `Overflow` | **Adopted.** |
| R7 (Minor) | Mock restart test needs a channel model (ramp ignores tune) | **Adopted.** Use a layout with a channel model as `mr_34_…` (`mock_layout.rs:1350-1387`). All six gates (Mock `lib.rs:1062, 1402, 2443`; UHD `control.rs:236`, `mod.rs:748, 802`) call one `linked(k)` per Provider, so one row per Provider's `linked` covers them; the tests above kill it. |
| R8 (Minor) | 1d's cf32 pool size `block_len·ch·8` wrong (code `·2·8`) | Closed by R2 (size assertion dropped). |

The plan is closed for re-check (AGENTS §9 step 3: at most once). What remains goes to failing-first tests and the S2a sub-step review.

---

## #74 S2a — sub-step review dispositions (Opus high `review-s2a` + Terra high `terra-s2a.md`; full mutation run `mutate-s2a.log`)

All decided by the orchestrator. Mutation: 4400/4402; G09 is a known survivor (known-survivors.txt); N74S2-MOCK-NEXT survived (= Opus M1).

| # | Source | Finding | Disposition |
|---|---|---|---|
| O-M1 | Opus major, confirmed by the run | `N74S2-MOCK-NEXT` names a test with no restart; survived | **Adopted.** Filter → `n74_s2_a_stream_linked_by_its_sc16_view_alone_restarts_with_its_segment`; rerun the row. |
| O-m1 | Opus | planned Mock rows missing: `rx_clipped` doubled per view; header `first_sample_time`; event-once | **Adopted** the first two (rows with killers: 1e's once-count and the header-equality test). Event-once: not needed (emit is structurally once after both publishes) — recorded, no row. |
| O-m2 | Opus | `view_tests` hand-builds `Rx`/root/clocks, breaks on any new field | **Adopted.** Replace with a `#[cfg(test)]` slot accessor on the Mock driven through the normal harness (plan's 1d option). |
| O-m3 | Opus | each view's contract and bytes-per-sample written in four places | **Adopted.** `RxView::contract()` and `RxView::bytes_per_sample()` in `ezsdr-radio` beside `rx_view_of`; the tree, Mock and UHD call them. Retarget rows on the moved text (same behaviour). |
| O-m4 | Opus, Terra note | spec text half-renamed (design/07 RM-38 "port's only link", design/09:109, MR-19) | **Deferred to S2c** (spec rewrite is S2c's); no change now. |
| O-n1 | Opus note | UHD `publish_view` writes a `rx_block_refused` timing row once per linked view: one refusal recorded twice | **Adopted as a fix in S2a**: one row per block, not per view. Its test is S2b's (UHD dual-view refusal). |
| T-m1 | Terra | 1e lacks the sub-LSB-field-then-rx-gain case with both views | **Adopted.** Add it (sc16 code taken after the gain). |
| T-m2 | Terra | retargeted N74S5-RXQ / -RXQ-IM now truncate instead of omit Q; names no longer describe them | **Adopted.** Update the rows' `name` to say "truncated instead of rounded"; Opus confirms they are still killed (4.8 → 4 ≠ 5). |
| T-m3 | Terra | 1h compares link payloads, not capture bytes/ContentHash | **Deferred to S2c** (6a's capture tests). |

---

## #74 S2b — sub-step review dispositions (Opus high + Terra high `terra-s2b.md`; full mutation run `mutate-s2b.log`)

All decided by the orchestrator. Mutation: 4430/4431, only G09 (known survivor). Opus: no major. Terra: three majors.

| # | Source | Finding | Disposition |
|---|---|---|---|
| T-M1 / O-m3 | Terra major, Opus minor | 5d (`mod.rs:2920`) stops after `arm()` with `NoLink`: a bundle stream published under the device-local index passes | **Adopted.** Drive a block through a recording link on `rx1_sc16`; assert it arrives there (nothing on stream 0) with device 1's clock node. |
| T-M2 | Terra major | 3c (`fake.rs:2589`) checks cf32 headers and drop counts, not payload | **Adopted.** Compare the cf32 bytes with the same Run without the stalled sc16 link, at a common cut. |
| T-M3 | Terra major | parity T3 (`parity.rs:1203`) compares first tick/len/flags/lost only (m1 asked for complete headers) | **Adopted.** Within each Provider, the two views' complete headers are equal except `contract`; across Providers the existing jump-field comparison stays. |
| T-m1 | Terra | 1h (`fake.rs:2578`) skips the head samples | **Adopted** if the head is deterministic on the Fake; otherwise record why it is skipped. |
| T-m2 / O-m2 | both | `N74S2-HW-D` (the helper's own `SCALE`) missing; the synthetic captures are built with the same `g()` as the comparator | **Adopted.** Add `N74S2-HW-D` on `SCALE` with the Fake rehearsal as its killer; the synthetic captures' cf32 bits are written from literal f32 values (independent of `g`). |
| O-m1 | Opus | `rx.rs:1677` n == block_len hides a stride taken from block_len | **Adopted.** n = 1 500 (still > slot for the BPS row, R2). |
| O-m4 | Opus | tests at `fake.rs:2545, 2590, 2616, 2654, 2689` read counts after reader threads: timing-dependent | **Adopted.** Run each 20 times (AGENTS §9 step 8) and report; any flake is fixed at its cause, not retried. |
| O-m5 | Opus | `w0/w1/wave/inputs` fixture copied at `fake.rs:2657, 2692` | **Adopted.** One helper. `compare_rx_overflow_views` duplication: accepted (needs `finish_in_place` first). |
| O-n | Opus notes | old `ur_12_…streams_only_link` overlaps the new table; `attached_linked` uses `rx_view_of(port, 8)`; `captured_all` counts events, not names | Debt for the Phase 8-end review / not observable as a false PASS (a missing `rec16` fails in `capture_of`). No change. |

---

## #74 S2c — sub-step review dispositions (Terra high `terra-s2c.md`; no behaviour change, so Terra alone; full mutation run `mutate-s2c.log`)

All decided by the orchestrator. Mutation: 4433/4434, only G09 (known survivor).

| # | Finding | Disposition |
|---|---|---|
| T-M1 | UR-17 (`design/18:338`) says a received block's bytes are planar `cf32`; with only `rx0_sc16` linked the UHD Module publishes an sc16 block only | **Adopted.** State each linked view's block (cf32 planar 8 B, sc16 planar 4 B I then Q), each built only while its view is linked. |
| T-M2 | MR-13 (`design/09:129`) gives one 8-byte stride and calls sc16 a "second block" | **Adopted.** State the construction per linked view, as T-M1. |
| T-M3 | EA-17 (`design/16:170`) calls `cf32` "the only contract a Phase 6 radio streams" | **Adopted as a fact fix, decided by the orchestrator** (the promise is unchanged: the Python sample readers read `cf32` and the recorder lookup selects `rx<k>`; `raw=True` is #133). Only the stated reason changes: the radio also streams `sc16` on `rx<k>_sc16`, which the Python client does not read. EA-9's default recorder stays `rx0` until S4. |
| T-m1 | `design/09:360` Mock test table credits `mr_07_prepare_cases` with cross-view Block coverage, and `mr_11_start_cases` with `rx0_sc16` | **Adopted.** Credit the tests that cover them (`n74_s2_a_block_link_must_be_its_streams_only_link_across_views`, and the sc16-only start test). |
| S2c-dep1 | 6a's size assertion cannot kill `Sc16 => 8` (the Sink reads at its own stride); killed by a pure test | **Accepted.** |
| S2c-dep3 | UR-34 lacks S3's `hw_n74_s3_sc16_receive_grid` and `hw_n74_s3_tx_loopback_level` | **Adopted** (fact): add them to UR-34's list in this round. |

---

## #74 S2 — Sol 6.2 step code review dispositions (`sol-s2-code.md`, a49dc247..6ac10e40)

No major. All decided by the orchestrator; minor-only fixes add no re-review (AGENTS §9).

| # | Finding | Disposition |
|---|---|---|
| 1 | UHD stalled-view test (`fake.rs:2607`) starts its ramp check at the first block it sees: a skipped first read passes | **Adopted.** Assert the first cf32 block starts at the same sample index as in an `rx0`-only Run (or at the Run's known first index), and the ramp from there. |
| 2 | sc16-only restart tests (`fake.rs:2648`, `mock_layout.rs:1954`) leave the old clock's end unverified | **Adopted:** assert the old clock's `ended_at` at the cut on both. Abort before a queued sc16-only start: **not adopted** — Abort/Stop go through the same `linked(k)` gate the restart tests kill, and the cf32 Abort tests cover the path. |
| 3 | UR-17 (`design/18:334`) says counts are once per stream, but `link_drops_seen` is per link | **Adopted.** Narrow the sentence to the sample/block counters and stream events; `link_drops_seen` is per dropped publish per link. |
| 4 | `N74S5-RXQ-PRE` (`mutations.json:39941`) also truncates the final rounding, so its second edit alone kills it | **Adopted.** Keep the final quantizer; mutate only the early field quantization. |
| 5 | `common/sc16.rs:117` duplicates `common/two.rs:188`'s multi-capture wait | **Adopted.** Reuse the existing wait, keeping the explicit failure for a missing capture. |

---

## #74 S3 — dispositions of Sol's test-plan review (sol-s3-plan.md), decided by the orchestrator, 2026-12-04
All findings adopted. Also adopted, the plan agent's assumed choices: keep the name `Iq` (now `[i16; 2]`); `HOST_CPU_FORMAT`/`OTW_FORMAT` and a const size table with a compile-time assert in `device.rs`; a `Cf32` alias for the f32 analysis helpers in `tests/common`; the FakeDevice records codes; split S3a/S3b/S3c.
- M1: native data calls exercised with a short return and two channels (RX: request 3, return 2 distinct samples per channel; assert request count, lengths, tick, codes — kills a removed `truncate(received)`; script a valid time spec to reach `Samples`). TX: the send stub reads literal sc16 bytes and sample counts for two distinct channels and a nonzero slice offset. The open's format is asserted before any stub touches a buffer.
- M2: the native async stub returns a positive `BurstAck` (channel position 1, nonzero tick); assert both and the event code. On the X300 the smoke requires the finite burst's own ACK besides B6's fault checks, and an independent level check: the same loopback Spec is run in the same session on the pre-S3 build (main) and the S3 build, and the received level and the capture's start index must agree (state the tolerance and its basis; conditions recorded per AGENTS §9 "bench values").
- M3: booking-time conversion is observed by literal codes in the held booking before dispatch and in the tiled payload after handover, not by `Arc` identity. If a source scan stays, it matches exact call tokens (`quantize(` must not match `dequantize(`), counts per call site, and finds the real test-module boundary (T3's production code included).
- M4: the tie that discriminates: book `±(0.5f32 / 32767.0)` → `[0, 0]` and the `±2.5`-scaled tie → `[2, -2]`.
- Minors: the Fake ramp wrap interval is chosen on the device sample lattice; `bench1115::sc16`'s floor uses `f64::from(dequantize(1))` with the inclusive eight-code boundary pinned (keep `B1115-50` in the affected rows); both opens use one format constructor; payload tracing in the Fake is opt-in (no unbounded second copy).
- Rows: `N74S3-REC` uses two distinct channels and observes channel 1 at the mutated output (`samples.to_vec()` is the site); `FMT-RX`/`FMT-TX` scoped to their functions; `BOOKQ` changes rounding only (keeps 32767). Keep `P1168` and `N125-2` killing; `T43`, `T45`, `BT1-39` (and `B1115-50` if touched) re-anchored.
- Split: S3a fixtures must keep unique tags over the 100 000-sample TX fixture (not `i + 1` in one i16 lane: use both lanes or a period that fits). S3b's spec text: RM-13's quantization sentence is qualified to the UHD Module until S5 (the Mock still clips cf32).
- After the amendment: the smoke's level tolerance max(0.5 dB, 3 × the spread of 10 pre-S3 repeats in the session) accepted (decided by the orchestrator; a gate threshold, not a user-visible value).

## Plan re-check (recheck-s3-plan-opus.md, recheck-s3-plan-terra.md), decided by the orchestrator, 2026-12-04
The plan's one re-check is spent; these go into S3's implementation brief as failing-first tests, checked at the sub-step reviews.
- Scan 3a dropped (2c/2d observe the codes; the helpers `iq_from_cf32`/`cf32_from_iq` in device.rs call Q/D by design).
- The format is asserted in each data-call test's setup (no test order is guaranteed), besides the compile-time assert.
- Level gate: the same S3c measurement code runs on both builds — S3c's test file is cherry-picked onto a bench branch from main, its commit recorded in `conditions.json`; the tolerance is `max(0.5 dB, 3 × spread)` capped at 3 dB; a reference whose tolerance would exceed 3 dB makes the cell INCONCLUSIVE, never PASS.
- REC: the Fake gains a per-channel observer of the recorded samples; 2d asserts channel 1 there, on a two-channel rig, with separate literal expectations per channel.
- Native stubs: `uhd_rx_metadata_*` default to NONE and no time spec (the existing Timeout test keeps its meaning); the buffer count is passed to the stub by the test.
- Rows: NATIVE-ACK split into its two mutants; NATIVE-TXPTR given a precise anchor or dropped with its reason (the existing pointer test already kills a channel swap).

---

## #74 S3a — dispositions of Terra's sub-step review (terra-s3a.md), decided by the orchestrator, 2026-12-04
Reviewer: Terra alone (a tests-only sub-step, AGENTS §9). Fixed by the orchestrator (small).
- Major 1 (adopted, fixed): `ur_23_txs_grouped_short_repeats_keep_channel_phase_aligned` built its two-channel waves off the grid (/2000, /3000);
  now `g(16·(c·997+i+1))`, `g(−16·(c·997+i))` — distinct per channel and per position, on the grid.
- Minor 2 (adopted, fixed): `assert_distinct_tags` in the three S4b tests that compare bursts by `played(k, …)`.
- Note (to S3b): the Fake ramp test locates today's unsigned wrap; S3b's test must check the signed 32 767 → −32 768 transition.
- Not ours: `bench1115_t3_probes_rehearse_on_the_fake` failed 3/6 on the untouched baseline in the implementer's runs (under parallel load);
  8/8 passed alone at the orchestrator's run. Watched at the gate; filed if it fails there.

---

## #74 S3b — dispositions of the sub-step reviews (Opus high: the agent's report; Terra: terra-s3b.md), decided by the orchestrator, 2026-12-04
Also the orchestrator's remote check: `cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -D warnings` fails (s3b-clippy.txt:
hardware.rs compile errors, 13 `useless vec!` and a `needless_range_loop` in tx.rs, others in device.rs, uhd.rs, tests/common/observations.rs).
All adopted unless marked.
- F1 (Opus M1 + clippy): `tests/hardware.rs` compiles under `--features uhd` again: `tone_at`'s burst (:535) and `tone_1msps`, `safe_pn_iq`
  through `iq_from_cf32` (as d9.rs:119, raw.rs:56); `tone_at` stays cf32 for the correlation. Every clippy finding in s3b-clippy.txt fixed;
  `cargo clippy --workspace --all-targets` and the `--features uhd` one both clean.
- F2 (Terra M1, Opus minor 4 — 2c/2d/2f): a booked sequence through the real booking path, two channels, non-grid cf32: book repeat A, then a
  switch to B (`radio.repeat_operation = "switch"`) with B containing 0.25 and a tie; assert the held booking's literal codes per channel
  before dispatch and the transmitted codes per channel (the Fake's per-channel observer) across the switch boundary. A held-tail close test
  asserting `[tail, [0,0]]` in codes. Name a mutation row each if a mutant would survive the existing rows (e.g. a switch-only conversion).
- F3 (Terra M2): `N74S3-NATIVE-TXPTR`'s test backs each tested slice with a sentinel sample beyond it, so the mutant reads in bounds and fails an
  assertion (no UB).
- F4 (minor): `FakeDevice::transmitted_on(chan, …)` uses the requested channel's rate, not channel 0's.
- F5 (spec): U11's Rejected column lists `fc32` on the host (UHD converts; twice the host bytes), not sc16. RM-13's sentence: `Q(x) =
  clamp(rne(fl32(x · 32 767)))`, no NaN clause (non-finite is refused before). RM-13's and UR-21's `*Test:*` lines name the new tests.
- F6 (leftovers): remove `test_support::g` and its self-test if nothing calls it; two.rs:25-26 doc (MARK on the imaginary code);
  protocol.rs `ramp()` doc moved back onto `ramp`; tx.rs:3302 comment. `HOST_CPU_FORMAT`/`OTW_FORMAT` not exported from lib.rs unless used.
- F7: `uhd_n74_rx_recv_short_return_on_two_channels` asserts only what it observes (drop the tautological buffer count; message honest).
- F8 (Opus note): `uhd_n74_no_fc32_literal_remains_in_uhd_rs` removed — the compile-time assert and `assert_open_formats` cover it (no source scan).
- Not adopted: Opus note control.rs inline Q (the plan's choice; rows anchor on it).
- Fix round done (all F1–F8; F6's tx.rs comment read as the stale duplicate in the uniqueness test). No re-check (decided by the orchestrator): F1 and F3 are settled by the compile/clippy runs and the full mutation lists at this commit; F2's tests are read by Sol's step-level review.

---

## #74 S3c — dispositions of Terra's sub-step review (terra-s3c.md; tests only → Terra alone), decided by the orchestrator, 2026-12-04
- M1 (adopted): an explicit mode, `EZSDR_N74_MODE=reference|s3` (no default; missing or unknown → panic before the device opens). `s3` without
  `EZSDR_N74_REF_DB` panics before the open; an `s3` run always ends in a level verdict line, and only PASS passes the test.
- M2 (adopted): `level_agrees` returns INCONCLUSIVE with fewer than 10 reference values; both modes require `EZSDR_N74_TRIALS` ≥ 10.
- M3 (adopted): the receive smoke requires both boards (`EZSDR_UHD_ARGS` and `EZSDR_UHD_ARGS1`); a missing one panics before any open with a
  message naming the variable (the gate needs both X300s, D8).
- M4 (adopted): `EZSDR_N74_TRIALS` < 10 is refused before the open (same check as M2).
- M5 (rejected): the bench procedure cherry-picks only `tests/common/n74smoke.rs`, `tests/n74_level.rs` and one `pub mod n74smoke;` line, not the
  S3c diff. The orchestrator built exactly that on main (pre-S3) with `--features uhd --test n74_level --test hardware --no-run` via rdev: it
  builds. The `sc16` use in common/mod.rs stays on the S3 side.
- Minor (adopted): the entry point's decisions (mode, reference count, trial count, final verdict) move into one pure function in n74smoke.rs
  with pure tests on both sides of each boundary; the hardware test only reads the environment, measures and calls it. A mutation row on it.
- Fix round done: M1–M4 + Minor (as two pure functions, check_run before the open and run_passes after — accepted). M3's refusal has no default-suite test (inside the #[ignore] test; accepted).

---

## #74 S3 — dispositions of Sol's step-level code review (sol-s3-code.md), decided by the orchestrator, 2026-12-04
All adopted.
- M1 (RF safety): the level cell's waveform stays within the bench amplitude limit (|x| ≤ 0.5 complex magnitude, plan/phase8/bench.md):
  a bounded waveform identical on both builds, and an assert of every sample's complex magnitude before booking (shared with the other
  hardware tests' check if one exists — reuse it). A pure test pins the bound on the waveform.
- M2: the ACK that satisfies the finite-burst gate is matched to that burst: stream, channel and the tick of the burst's end (a stale flush
  ACK or another burst's does not count). Pure tests: a stale ACK alone → no PASS; the matching one → PASS; wrong channel/tick → no PASS.
- M3: the receive smoke reads each board's motherboard serial, prints it in each cell's line, and requires two distinct serials (same serial
  twice → panic before measuring, naming both variables).
- M4: the level verdict applies the reference-derived tolerance to each S3 trial (every trial must agree; one outside → FAIL; INCONCLUSIVE
  rules unchanged). Pure tests with the counterexample (-36 ×5, -24 ×5 vs -30 ×10 → FAIL).
- Minor 1: the Fake's playback record stores the accepted prefix per channel (the same `n` as the send trace), so `transmitted_on` shows only
  what UHD would consume; a test with unequal channel lengths.
- Minor 2: the grid check compares bits (`to_bits`), so −0.0 is off the grid; a test.
- Minor 3: the 2026-12-04 Changes row of design/18-uhd-radio.md says the wire format is unchanged and the transmit rounding is now Q's
  round-half-even (UHD's scalar tail truncated toward zero, so some codes move by one LSB); check KL-5's wording stays true.
Each new decision gets an `N74S3-` row naming its killer.

## Fix round and re-check (Opus: no major; Terra: recheck-sol-fix-terra.md), decided by the orchestrator
- All seven items closed (both re-checkers). Rows N74S3-* 42/42 killed (mutate-solfix.log).
- Terra Major (adopted, fixed by the orchestrator): the ACK window was ±0.5/1 ms; now [end − 200, end + 2 000] root ticks (one sample before,
  ten after at 1 MS/s; X300 evidence end + 1, split sends −3…+53, bench-results.md); a test with another burst's ACK 5 samples before and
  25 after. INFERRED for other rates; the smoke runs at 1 MS/s only. The first bench ACK is read against it.
- Opus minors (adopted): the unused import removed and the file header lists what main must have; the fourth bench-amplitude copy kept with
  its reason (the file must build on pre-S3 main); row N74S3-ACK-END on the end-tick formula; a NaN trial prints a NaN worst difference.
- 2026-12-04 (orchestrator, found by the S5a run): S3c broke GZ-8 (governance.rs gz_08): an ignore text other than the one string, a hardware test outside hardware.rs (n74_level.rs), and sc16.rs naming EZSDR_UHD_ARGS in a pure test. Fixed: the level test moved into hardware.rs (the bench branch copies n74smoke.rs and the function), the strings renamed; the pre-S3 copy builds on main (rdev, --no-run). The S3 implementer ran only -p ezsdr-radio-uhd; S5's briefs name the acceptance suite.

---

## #74 S4 — review dispositions (Opus high + Terra high `terra-s4.md`; full mutation run `mutate-s4.log`)

All decided by the orchestrator unless marked owner. The owner still decides the SB-25 consequence (Q2) and the KL-5/KL-52 text (Q3).

## Design decision (orchestrator): where a reader learns an artifact's width
Terra M2/M3 and Opus m4 share one cause: `_artifact_bytes_per_sample` (`session.py:230`) guesses the output from the artifact's id or uri
(`mem:<o>/`, `_<o>[_capture_<n>].sigmf-data`), and falls back to the Session profile's feeds. Overlapping output names (`rec`/`x_rec`)
or request ids (`capture_1`) defeat it, and a child Run's artifact is read with the parent's feeds.
**Decision:** a reader takes the width only from an authoritative owner of the artifact, never from its name:
- a Run's Manifest files every artifact under the output whose Sink returned it (`artifacts: BTreeMap<Ident, Vec<ArtifactRef>>`, RS-38,
  `crates/ezsdr-kernel/src/manifest.rs:328`): `RunResult` and any reader holding a Manifest find the output by membership (compare the
  whole ArtifactRef or `(id, uri)`), and that output's feed port gives the width;
- a Session capture requested through `sdr.rx` knows its recorder at request time: keep the recorder (hence the feed) with the handle;
- `Session.pieces(artifact)` / `samples(artifact)` on an artifact the Session cannot attribute (a child Run's, say) raise `Error` naming the
  remedy (`result.pieces(artifact)` of the owning RunResult), before any read; no fallback to the profile's feeds and no uri matching.
- Every message that points the user to a reader (`CaptureGap`'s, say) names the reader that owns the artifact.
Rejected: (a) keep uri matching and patch collisions — the heuristic stays wrong for names the Sink may choose later; (b) width from
`size_bytes ÷ accounted samples` — Fable's minor (a half-accounted cf32 artifact read as sc16 silently); (c) a format field on
`ArtifactRef` — a Kernel schema change for what the Manifest already records by membership.

| # | Source | Finding | Disposition |
|---|---|---|---|
| O-M1 / T-M1 | both | one-channel sc16 capture allocates its decoded array after `read`: a failed allocation loses a held capture (`session.py:776, 799`) | **Adopted.** Allocate before `read` whenever the view is sc16, at any channel count, in `_read_capture` and `pieces`; one-channel tests beside `test_capture_memory.py:376/388`, each with a row. |
| T-M2 | Terra | `rec`/`x_rec` (and `capture_<n>`) collide in the uri matcher | **Adopted** via the design decision above; test: outputs `rec` and `x_rec` of different views, `result.capture("x_rec")` and `pieces` of each artifact. |
| T-M3 / O-m4 | both | `Session.pieces` of a child Run's artifact uses the parent profile's width; `CaptureGap` points to `sdr.pieces` | **Adopted** via the design decision; test: default sc16 Session, child Run on a cf32 profile, `sdr.pieces(child_artifact)` raises `Error` naming `result.pieces`, and `result.pieces` reads it; the gap message names the owning reader. |
| O-m1 | Opus | the length check's silent direction (cf32 bytes read with `sc16=True`) untested | **Adopted.** Test it; make it N74S4-LEN-CHECK's killer. |
| O-m2 | Opus | P02 retargeted away from the cf32 deinterleave, which is still reachable | **Adopted.** Restore P02 on cf32; add a separate sc16 row. |
| O-m3 | Opus | EA-9's SB-25 claim untested; how it reaches Python unknown | **Adopted.** Pin where a default-profile Spec Run feeding `radio.rx0` reports SB-25 (Rust server test and Python), and state that in EA-9. Do not change how refusals surface (not S4's). |
| O-m5 | Opus | KL-5 sentence has two "and"s | **Adopted** (split after "200 MS/s)"); goes to the owner with KL-52. |
| O-m6 | Opus | D6's line placed in EA-17, not EA-16 | **Accepted** (beside the cf32 waveform layout); noted here. |
| T-m1 | Terra | design/16:194 says the loopback holds the rotated waveform exactly | **Adopted.** State the asserted bound. |
| T-m2 | Terra | EA-17d names pre-read allocation for multi-channel only | **Adopted.** Align with the O-M1 fix (sc16 at any channel count). |
| O-n(b) | Opus note | raw `read()` bytes and `keep=True` files on the default profile are now sc16/`ci16_le`; old `np.frombuffer(…, "<c8")` code reads wrong values | **Adopted** as one line in EA-17's Ceiling (owner decision D3/D4 made this; the line states it). |

## Re-check (Opus high + Terra high, `terra-s4-recheck.md`; fix-round rows 187/188, J199 survived)

| # | Source | Finding | Disposition |
|---|---|---|---|
| R-T1 (Major) | Terra | `Session.pieces` refuses a capture the Session requested through `set(Target.output("rec"), "sink.capture_samples", n)`: `_submit` records only vocabulary actions (`session.py:1067`) | **Adopted.** Record the dispatched output for every admitted action that can produce a capture (SetParameter on an output included); test the `set` path. |
| R-O1 | Opus (owner-visible) | `sdr.pieces(child_artifact)` worked at HEAD and now raises `Error` | **Decided by the orchestrator to keep today's behaviour instead of asking**: the Session attributes a child Run's artifact through the Manifest of the child Run it started (it holds the child's RunResult or Manifest), by the same membership rule; only an artifact no Run of this Session owns is refused. No user-visible change from HEAD except that refusal. Test: `sdr.pieces(child_artifact)` on a cf32 child under a default sc16 Session returns the child's values. |
| R-O2 | Opus | J199 survives: its killer's Manifest has no `spec`, so the mutant raises another `Error` | **Adopted.** Assert the message "wrote no artifact rec" (or give the Manifest a Spec with a feed) so only the intended refusal passes. |
| R-O3 | Opus | `samples()` on a RunResult artifact raises a `CaptureGap` naming `sdr.pieces` | **Adopted.** The gap text names the owning reader (pass the reader through), or names both; pin it. |
| R-O4 | Opus | stale text `session.py:62` (CaptureGap docstring), `test_easy_api.py:691` comment | **Adopted.** |
| R-O5 | Opus | `_read_capture`'s length check runs after `read` | **Adopted** (cheap): check before the read as `_pieces` does. |
| R-O6 | Opus | no test feeds the `events()` list branch of the `_call` scan into `pieces` | **Adopted.** One test. |
| R-T2 | Terra | EA-17c says every `CaptureGap` names `sdr.pieces`; KL-21 likewise | **Adopted** for EA-17c. KL-21 is KL text: write the corrected sentence and quote before/after in the report; the owner approves it with KL-5/KL-52. |

---

## #74 S4 — Sol 6.2 step code review dispositions (`sol-s4-code.md`)

All decided by the orchestrator.

| # | Finding | Disposition |
|---|---|---|
| 1 (Major) | `b.pieces(artifact_from_a)`: two Sessions produce the same `(id, uri)` with different hashes; B's ownership check passes, B's capture is read with A's continuity and consumed | **Adopted.** (Pre-existing at HEAD in effect — no check at all then — but S4's ownership check is the place to close it.) Ownership matches the whole recorded artifact identity (`id`, `uri` and `hash`, from the `CAPTURE_WRITTEN` payload or the child Manifest) before any `read`; a mismatch raises `Error` and sends nothing. Test: two default Sessions, different waveforms, `b.pieces(a_artifact)` refused, then `b.pieces(b_artifact)` returns B's samples. |
| 2 | recorder selection and width read the user-mutable `sdr.profile` | **Adopted.** Both use one private snapshot of the connected profile, taken at connect; test: mutate `sdr.profile`'s feed after a request, `rx.result` still reads 4 B/sample. |
| 3 | EA-16's table implies a child `RunResult.pieces` reads any artifact its Session serves | **Adopted.** State the child result's ownership check; keep `read`'s broader uri scope. |
| 4 | `-0.0` vs `+0.0` accepted by numeric equality in the exhaustive sc16 oracle; P02's cf32 killer checks shape only | **Adopted.** Compare float32 bit patterns; assert both channels' values in P02's killer. |
| N1 | timeout-then-late-event ownership through `pieces` untested | **Adopted** (one test: `CaptureTimeout`, then the late event via `wait_for`, then `pieces`). |

## Re-check (Opus high): Sol's major closed; no new major
| # | Finding | Disposition |
|---|---|---|
| RC-m1 | two Sessions writing identical bytes (Mock, no noise, no transmit) share id, uri and hash; `b.pieces(fa)` reads B's capture with A's continuity and consumes it | **Adopted** (cheap): `_identity` also includes the artifact's continuity (its canonical JSON); test: two silent default Sessions at different first ticks, `b.pieces(fa)` refused, `b.pieces(fb)` reads. Minor-only: no re-review. |
| RC-n1 | a raw submit to an output with no feed in `_bindings` takes cf32 width silently | No change: such an output has no feed, so it is not a recorder and writes no samples (SB-17: an output's feed is mandatory). |

---

## #74 S5 — dispositions of Sol's test-plan review (sol-s5-plan.md), decided by the orchestrator, 2026-12-04
All adopted. No plan re-check (decided by the orchestrator): the dispositions bind the implementation brief as failing-first tests and are
checked at the sub-step reviews (AGENTS §9 step 3).
- M1: `tx_clipped` counts the saturated sample-channel pairs of every held burst after admission, with or without `sim.channel` (MR-36 as
  written). Test: a finite burst with (2.0, 0.0) and no `sim.channel` → counter 1 (and its mutation row).
- M2: the ramp's imaginary tag is pinned at channel position 63 (`D(32256)`); the real wrap checks stay at 32767 → −32768 and 65535 → 0. C5's
  "wrapping 512·c" needs no wrap (max 32256).
- M3: every test known to go red in S5b is rewritten in S5b (the second ramp block's `D(len)`, the two-channel loopback's `D(8)`, reactive
  PONG, the settling head, and any the census finds); none deferred to S5c. The census runs with `--no-fail-fast` and a server built from the
  same copy; the census only finds broken expectations — each rewritten test gets an exact, independently computed value assertion.
- M4: test 1c adds a medium supplying 0.4 LSB with RX amplitude 4 → `D(2)` (Q before the gain as well gives 0), and a receive product at a
  binary32 tie that tells C3's f32 cast from rounding the product in f64.
- M5: a two-channel repeat with `D(100) + 0.4 LSB` in channel 1's imaginary component at TX amplitude 4 → `D(400)` (a bypass gives `D(402)`);
  the same witness on the replacement waveform of a repeat switch.
- Minors: the ramp-cast mutant is the old formula (the two casts are equivalent); `RXQ`'s killer is 1c or 2a, not 2b. Python keeps an exact
  oracle on the ideal loopback (aligned samples == independently computed D(Q(x))); C8's least-squares phasor only for rotated captures, with
  bounds derived from the quantization error. Spec: D7's `D(−32768)` in RM-2; the second Vision sentence (§23) on the Mock clipping at
  contract full scale; KL-16 no new line.
- C1–C8 as the plan assumes, with the changes above (decided by the orchestrator). C7: counter names stay; their meaning is D5's (saturations).

---

## #74 S5a — dispositions of Terra's sub-step review (terra-s5a.md; tests only → Terra alone), decided by the orchestrator, 2026-12-04
- M1 (adopted, S5a fix round): Python `rotation()` checks the fitted phasor's magnitude against a quantization-derived bound (a 0.5·x loopback
  fails); ideal-profile channel tests keep exact, independently computed sample expectations; callers that discard the phasor still get the
  magnitude check.
- Minor 3 (adopted, S5a fix round): where an independent expected rotation exists (a known LO offset and rate), compare against it; else
  derive the residual bound from the waveform and capture length, stated in a comment with its arithmetic. Same for protocol.rs:409.
- Minor 2 (adopted, S5b): mock_layout.rs:1200's 1e-6 rotated-magnitude check goes to S5b's rewrite and census list.
- Fix round done: rotation() asserts |phasor|=1 within e·√N/‖x‖ (derived; no independent rotation exists, the LO phase is random); ea_09 the same. Committed.

---

## #74 S5b — dispositions of the sub-step reviews (Opus high: agent report; Terra: terra-s5b.md) and the row run (mutate-s5b.log: 28/29,
## N74S5-RXQ-IM survived), decided by the orchestrator, 2026-12-04
- F1 (Opus M1 = Terra M1 = the survivor): `N74S5-RXQ-IM`'s filter becomes `mr_33_gain_scales_the_samples` (it pins quantized imaginary bits
  0x3eff65ff); no new test.
- F2 (Opus minor 2): `tx_clipped` counts only held bursts: a test where a (2.0, 0) burst is accepted and an identical second one is refused
  (overlap, RM-15) → `tx_clipped == 1`; a row that moves the count before the booking refusals, killed by it.
- F3 (Opus minor 3, Terra minor): the ramp's `rem_euclid(65_536)` is redundant with the `as u16` cast (two's-complement truncation wraps
  negatives too): remove it, so no modulus mutant can survive; retarget S4A-30 to the remaining text; fix the test's duplicate `(0, 0)` to
  `(65_536, 0)` and add `(-1, D(-1))`-style negative-tick cases if negative ticks reach the ramp.
- F4 (Opus minor 4): outside channel mode count saturations without building the decoded `Arc<[f32]>` (no 2 GiB transient for a long
  repeat); the count is the same function's (one rule), and the existing M1 test still pins it.
- F5 (Opus minor 5): hostmem's "(RM-2/RM-13 text lands with S3)" comments; the channel.rs boundary comment.
- Fix round done (F1–F5; F3 read as the Mock's ramp — the UHD Fake's rem_euclid stays, S3's). F1's retarget to mr_33 still SURVIVED (mutate-s5bfix.log: mr_33's imaginary product lands on D(16345) without Q too, reproduced in a /tmp copy); the orchestrator gave the receive test an imaginary witness (d(3), d(3)) → D(5) on both, and the row's killer is that test (mutant fails it in the /tmp copy). Python 185 OK, workspace 4132 OK.
- Correction (orchestrator, 2026-12-05, after the S5 full run: 4371/4373, M48 SURVIVED): S5b's rewrite of `mr_33_gain_scales_the_samples`
  read `radio.received(0)` twice; `received` drains the link, so the per-sample loop ran over nothing (a vacuous test). That, not a numeric
  coincidence, is why `N74S5-RXQ-IM` survived on mr_33 (the note above is wrong on the cause). Fixed: the capture is read once; the test passes
  on the code (the values were right) and M48, M29, N47S4-46/47/54/55 are killed (mutate-m48.log 6/6). The orchestrator's /tmp probes reused
  the shared review target and needed `touch` to rebuild (AGENTS §7); the RXQ-IM probe's "mutant fails" result was checked by the row run.
  A test that reads `received(…)` once per capture is now the rule for the S5 review prompt.

---

## #74 S5c — Terra (terra-s5c.md): no major; two comment minors fixed by the orchestrator (-0.0's oracle is +0.0; the Provider comparison is implied by the oracle checks). Single channel accepted (the loopback sessions open c0 only; two-channel parity is S5b's M5 test on the Mock and S3's on the Fake). No row: each side's mutants are killed by its own tests (decided by the orchestrator).

---

## #74 S5 — dispositions of Sol's step-level code review (sol-s5-code.md), decided by the orchestrator, 2026-12-05
All adopted.
- M1 (O1 oracle, crates/ezsdr-mock-radio/tests/mock_channel/o1.rs): `observed` no longer accepts any sample within UNDONE_BOUND after undoing
  the rotation. Expected slots are compared against the expected I/Q forward-rotated (phasor estimated from the capture, as the test already
  can) and quantized by the test's own independent Q/D (not hostmem), to the code (exact, or the ±1 code the phasor estimate's error
  allows — derive and state it); absence checks decode the widely spaced tag directly, so a single leaked sample of a dropped burst is seen.
  Failing-first: Sol's two counterexamples (slot 4 substituted by sample 5 in repeat tag 7 seed 3; burst 13 leaking only sample 0) as tests
  or as mutation rows that the new oracle kills.
- Minor 1: reactive PONG also asserts every received component is on the grid (bits of D(code)); the Python ideal-loopback exact check adds an
  off-grid input whose expected values are computed in the test (numpy float32, rne, 0x38000100), not by uploading a quantized waveform;
  protocol.rs:145's reference uses an independent Q/D written in the test, not the production helpers.
- Minor 2: drop `N74S5-RAMP-IM-WRAP` and MR-13's position-64 claim; keep the position-63 `D(32256)` check.
- Minor 3: the −32768 and huge-finite saturation tests assert the capture length before the bit checks.

## Fix round and re-check (Opus: no major; Terra: recheck-s5-terra.md), decided by the orchestrator, 2026-12-05
- All of Sol's findings closed (both re-checkers).
- Terra Major (adopted, fixed by the orchestrator): O1's expected-slot comparison also requires each delivered component to be `D(code)` bit
  for bit (`(code as f32) * SCALE`), so an unquantized receive is not rounded into a match.
- Opus minors (adopted): CODE_SLACK's comment names the real f32 steps (the cast and `on_wire`'s product; the Mock rotates in f64); the Python
  comment says a bypassed *receive* conversion fails (a transmit-only bypass is the gain-4 tests').
- Terra minor CODE_SLACK boundary test (not adopted): the slack only widens acceptance within 0.01 code of a midpoint, the delivered value
  must now be on the grid, and Opus bounds the f32-vs-f64 difference at ~4e-4 codes (25× inside); a synthetic near-midpoint fixture would test
  the test. Terra minor protocol fixture on the grid (noted): the reactive grid check and the n74_s5 tests cover a bypass.
