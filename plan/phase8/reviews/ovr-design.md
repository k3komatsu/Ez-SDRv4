# overflow_restart (RM-17 = G + w) — design (Opus draft with the owner's decisions) and Fable 5.2's review

---- design.md

# `overflow_restart_gap_ns` = 140 ms + one no-cut receive wait — design draft (AGENTS §9 step 0)

An Opus subagent drafted this read-only on 2026-12-02, on `main` at `3250af87`. **VERIFIED** means the claim was read in the code, in the UHD 4.10 source (image `ezsdr-v4-dev:uhd4.10`, `/root/tmp/uhd-4.10.0.0/host/lib`) or in a bench record. **INFERRED** means it was derived and not observed. UHD paths are relative to `host/lib`.

## 1. Recommendation

**Keep the owner's formula, on a corrected footing (alternative A).**

The envelope key stays one integer:

- `radio.timing.overflow_restart_gap_ns`: 140 ms on `x3xx`, 0 on `ideal`. Its schema does not change.
- It becomes the *fixed part* **G** of RM-17's bound.

The bound: after an overrun, the stream restarts at the latest **G + w after r**.

- **w** is the restarting stream's receive wait with no cut pending.
- On `x3xx`, w = one block of `radio.rx.block_len` samples at the stream's rate, plus the 3 ms delivery allowance, at most 100 ms. On `ideal`, w = 0.
- w is computed by **one** integer function in `ezsdr_radio::x3xx`. These all call it: uhd-rx's UR-17 wait, MockRadio's MR-21, the measurement harness, and the S4 and S9 tools.
- The FakeDevice gets w from the wait it is handed by the call that finds the overflow.

Three companion changes belong to the same step:

- **(a)** With a cut pending, uhd-rx never waits longer than the no-cut wait before the cut. Today that wait can be 100 ms. Without (a), the formula is not a bound for a stream with a Stop booked ahead (§6, H5).
- **(b)** The overflow measurement (S4 and the record's overflow group) measures from the reader's resume instant, recorded when the stall ends. Today it estimates that instant from the first sample.
- **(c)** KL-15's row is rewritten (§7a).

**The bench reading behind the decision does not hold (§2).**

- The 157.8 ms at 1 MS/s with 65 536-sample blocks is an offset in the estimate. The stall timer starts when the first *block* arrives and fires on the block grid, but the estimate counts from the first *sample*.
- Measured from the reader's actual resume, the restart was about 66–67 ms, the same as with default blocks.

**The formula is still right, for another reason.**

- UHD 4.10 reads an overrun **one receive wait late** when the overrun notice reaches the streamer after its zero-timeout poll. This path is VERIFIED in the source and has never been seen on the bench.
- 140 ms alone does not cover that wait when the wait is long.

AGENTS §9 sends a refuted premise back to the owner: Q1.

## 2. Premise check: what the 2026-12-02 S4 run measured

**What the decision rests on.** Decision (1) (`plan/phase8/bench-results.md:499`) answers the question at `:498` ("65 536 の block の 1 MS/s の 140 ms 超え"). That question rests on:

- (C) at `:492`;
- `bench/2026-12-02-4b/README.md:7`: "the rise is about one block's duration (65.5 / 6.6 / 2.6 ms) — the late overflow read KL-15 names".

**The estimate** (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2592-2620`):

`restart_after_resume = gap_end − (capture_first + (after_ms + stall_ms)·rate)`

Its own interpretation string already says "INFERRED: the stall begins after the host receives the first block, so the estimated resume sample is early and this value is high-side" (`:3072-3073`). The size of that offset was never computed.

**The reader resumes later than the estimate by two terms:**

- **The first block's fill.** uhd-rx starts the stall timer when the first block reaches it (`stall_at = Some(self.host.now())`, `crates/ezsdr-radio-uhd/src/provider/rx.rs:807-811`).
  - That cannot happen before the block's last sample exists, which is B/rate after the first sample.
  - The first block is whole because UHD waits per packet (`include/uhdlib/transport/rx_streamer_impl.hpp:176-187`).
- **The block grid.** The stall fires at the top of the first turn that is at least `after` past that receipt (`rx.rs:252-260`), and turns come once per returned block.

So, as a formula:

- bias(B, rate) = t_k − after
- t_j = ⌈j·B/1996⌉·1996/rate, the instant block j is complete; 1 996 is the X300 packet (`design/09-mock-radio.md:55`)
- k is the first j with t_j ≥ t_1 + after
- after = 500 ms in both runs. The raw S4 log headers say "500 ms before the stall" (release `2026-12-02-4b`; local copy `~/.cache/ezsdr-bench/2026-12-02-pack/4b/hw_s4_overflow_gap.36.log`).

**Board #1 (36), quiet host, 20 complete trials a cell.** Day 1 is the default 2 000-sample block (`bench/2026-11-30-4b/results/trials.jsonl`). Day 2 is 65 536 (`bench/2026-12-02-4b/results/trials.jsonl`, log `hw_s4_overflow_gap.36.log`). Medians in ms:

| rate, stall | day 1 (2 000) | day 2 (65 536) | rise | Δbias (model) | rise − Δbias | first-block part of Δbias (a lower bound) | one block (README's reading) | Δ device gap |
|---|---|---|---|---|---|---|---|---|
| 1 MS/s, 20 s | 73.895 | 157.775 | 83.880 | 85.828 | −1.948 | 61.876 | 65.536 | −111.727 |
| 10 MS/s, 2 s | 69.308 | 78.099 | 8.791 | 10.778 | −1.988 | 6.188 | 6.554 | −10.770 |
| 25 MS/s, 1 s | 68.521 | 70.023 | 1.503 | 3.194 | −1.691 | 2.475 | 2.621 | −6.322 |
| 50 MS/s, 0.5 s | 68.192 | 68.510 | 0.318 | 1.916 | −1.599 | 1.238 | 1.311 | −3.595 |
| 100 MS/s, 0.1 s | 68.150 | 67.610 | −0.541 | 0.639 | −1.179 | 0.619 | 0.655 | −2.497 |
| 100 MS/s, 0.5 s | 68.421 | 67.558 | −0.863 | 0.639 | −1.502 | 0.619 | 0.655 | −2.820 |
| 100 MS/s, 2 s | 68.846 | 68.138 | −0.708 | 0.639 | −1.347 | 0.619 | 0.655 | −2.665 |
| 200 MS/s, 0.5 s | 68.460 | 66.553 | −1.907 | 0.349 | −2.257 | 0.309 | 0.328 | −2.007 |

- **P1 (VERIFIED, a lower bound).**
  - At 1 MS/s, the first-block term alone moves the estimate by 61.9 ms between the two block lengths. So at most 83.9 − 61.9 = 22.0 ms of the rise can come from the device.
  - A late read of one no-cut wait would add 68.5 ms, or 63.5 ms if it also happened at 2 000-sample blocks.
  - So it did not happen in these trials. At 10 MS/s the same argument leaves 2.6 ms for the device, against a 9.6 ms wait.
- **P2 (INFERRED: host latency neglected).**
  - With the block-grid term added, the model leaves a constant −1.2 … −2.3 ms in every cell.
  - Corrected medians: 66.2–67.4 ms at 65 536, against 68.0–68.9 ms (#1) and 68.0–68.7 ms (#2) at 2 000 on day 1.
  - Corrected maxima: 69.5 ms at 65 536 and 70.2 ms at 2 000.
  - Long blocks did not lengthen the restart.
- **P3 (VERIFIED in the records).**
  - The device-side gap (first lost sample to the restart) does not depend on the estimate, and it got *shorter* at every rate: by 111.7 ms at 1 MS/s.
  - A restart one wait later would have lengthened it, unless the overrun itself had moved about 180 ms later.
  - Why the overrun came about 110 ms later in the stall at 1 MS/s with long blocks is unexplained (INFERRED: how full the host buffer was when the stall began). RM-17 does not bound the gap, so this does not bear on the bound.
- **P4 (INFERRED).** Why S4 cannot show a late read:
  - At 1 MS/s the overrun comes about 6.1 s into the 20 s stall: stall + restart − gap = 20 000 + 68.9 − 13 964.8 ms.
  - The overrun notice is posted when the radio reports it (`rfnoc/radio_control_impl.cpp:1331-1341`).
  - So it has about 14 s to set the streamer's flag (`rfnoc/rfnoc_rx_streamer.cpp:330`) before the reader polls.

So the README's "rise ≈ one block" comes from the estimate, not the device. KL-15's INFERRED clause "the receive wait with no cut can read the overflow late at 65 536-sample blocks and low rates" (`KNOWN_LIMITATIONS.md:230`) was not shown by this run, although §6 shows the path exists.

## 3. The user-facing contract

**What an experimenter can rely on**

1. **Where the next block starts.**
   - After an overrun at `f`, the samples from `k_f` are lost, and the stream restarts at the latest **r + G + w**.
   - The next block begins at the first sample at or after the restart. It is flagged `GAP_BEFORE | RESTARTED`, with `lost` equal to its whole time jump (RM-17, `design/07-radio-model.md:190-191`).
   - What r is:
     - on MockRadio, r = f (an injected fault);
     - on the USRP, r is the instant uhd-rx resumes its receive calls.
   - A second overrun inside the gap adds its loss, and the later restart governs (unchanged).
2. **G** is the envelope's `radio.timing.overflow_restart_gap_ns`: 140 ms on `x3xx`, provisional (KL-15), and 0 on `ideal` (`crates/ezsdr-radio/src/x3xx.rs:416-418`, `crates/ezsdr-radio/src/channels.rs:354`).
3. **w** is the receive wait of the segment running at `f`, with no cut pending.
   - On `x3xx`: min(⌈block_len · root ticks a sample⌉ + 3 ms, 100 ms), computed in root ticks and rounded up.
   - On `ideal`: 0.
   - `block_len`:
     - on the UHD Module, the binding's `block_len` (1…65 536, `design/18-uhd-radio.md:174`), or 2 000 when absent (`:240`);
     - on MockRadio, always 2 000 (`design/09-mock-radio.md:71`, MR-12).

   | block | rate | w | bound G + w |
   |---|---|---|---|
   | 2 000 (both Providers' default) | 1 MS/s | 5.000 ms | 145.000 ms |
   | 2 000 | 10 MS/s | 3.200 ms | 143.200 ms |
   | 2 000 | 100 MS/s | 3.020 ms | 143.020 ms |
   | 2 000 | 200 MHz / 2 040 ≈ 98.04 kS/s (the bottom of the receive grid at a 200 MHz clock, `x3xx.rs:27-43`) | 23.400 ms | 163.400 ms |
   | 65 536 | 1 MS/s | 68.536 ms | 208.536 ms |
   | 65 536 | 10 MS/s | 9.554 ms | 149.554 ms |
   | 65 536 | ≤ 675.6 kS/s (e.g. 390.625 kS/s) | 100 ms (the cap) | 240 ms |
   | any | `ideal` | 0 | 0 |

4. **MockRadio plays the bound exactly.** `k_g` is the first sample at or after f + G + w (MR-21), so a Mock Run loses at least what the USRP can lose. The USRP usually restarts much sooner (§6, H7).
5. **Both Providers give the same number** for the same stream, block length and rate, because they call one function.

**What the Manifest records**

- `<module>.envelope.timing.overflow_restart_gap_ns` = G (RM-20, `design/07-radio-model.md:223`; `crates/ezsdr-radio/src/lib.rs:545-561`).
  - The schema keeps its five members.
  - Only the field's doc comment (`lib.rs:554-555`) changes, so `schemas/radio/envelope.v1.json`'s description is regenerated (AGENTS §6: no version bump).
- w is not recorded. It follows from:
  - the binding section (the selector's `block_len`, or the default);
  - the stream's rate (the Manifest's sample clocks);
  - spec 18's constants: the 3 ms allowance (`design/18-uhd-radio.md:63`) and the 100 ms cap (`:280`).

**What an experimenter cannot rely on**

1. The USRP restarting at the bound: it usually comes about 67–70 ms after r on a quiet host.
2. Any bound measured from `f`: the loss includes the reader's own stall. RM-17 bounds the restart after r, not the gap.
3. r appearing in the Manifest: a host stall that delays uhd-rx is not recorded. Only the test builder's stall is, after (b).
4. G outside the measured conditions: KL-15's INFERRED parts (loads beyond H4, two channels, other boards).
5. A Spec constraint on the key bounding the whole bound: it bounds only G (Q2).
6. Sample times after the restart being exact: they are rounded to the lattice (KL-8, `KNOWN_LIMITATIONS.md:70-76`).

## 4. Alternatives and why they are rejected

**B. A per-stream value computed at configure and recorded per stream** (a `radio.rx.s<k>.…` key, or per-stream envelope members).

- Gain: exact, and the Manifest describes itself.
- Rejected because:
  - The TimingEnvelope is five `One(Int)` capabilities declared on the device node before any configuration (RM-6, `design/07-radio-model.md:86`), and the generic matcher judges them at `validate()` (Vision §13 rule 2, `design/vision/03-simulation-mock-and-time.md:76`). A per-stream value depends on the rate the same Spec chooses.
  - The envelope document holds exactly five timing members and refuses others (RM-20, `:223`).
  - Every measurement record would have to cover the new comparable key (`crates/ezsdr-radio/src/measurement.rs:434-437`).
  - Nobody asks for the exact constraint. A repository search for `overflow_restart_gap` over `*.py`, `*.json`, `*.toml` and `*.yaml` (v3 excluded) finds only measurement records, test fixtures, the schema, `mutations.json` and a triage file. No Spec names the key.

**C. G plus a separate formula key** (for example, the cap or the allowance as `radio.timing.*`).

- Rejected because:
  - It adds a sixth timing member, touching RM-4 `:72`, RM-6 "five" `:86`, RM-20 "exactly five" `:223`, RM-35's table `:351`, and the schema.
  - No measurement can isolate the new value, yet records must cover it.
  - It would record constants that no Provider varies and the spec already states.

**D. Refuse block lengths whose wait exceeds a limit, and keep 140 ms.**

- Rejected because:
  - It removes part of UR-5's 1…65 536 (`design/18-uhd-radio.md:174`) at low rates. 65 536 at 390.625 kS/s is a measured configuration (KL-7, `KNOWN_LIMITATIONS.md:63`).
  - A new refusal is user-visible and needs the EA-16 check.
  - The late read still adds up to the allowed wait. H4's corrected maximum (117.8 ms, §6 H7) leaves 22 ms under 140 ms, and default blocks already need 23.4 ms at the bottom of the grid.

**E. One constant, 240 ms (140 + the 100 ms cap).** The strongest alternative.

- Gain:
  - sound for every wait, even with a far cut pending, so (a) is not needed;
  - one literal, and no per-stream function.
- Rejected for fidelity and the weaker compare:
  - The Mock plays the bound. Every `x3xx` Mock overrun would lose 240 ms: 1.66× the formula's 145 ms on a default 1 MS/s stream, and about 3.5× a quiet X310's ~68 ms.
  - `LowerBound` 240 ≥ m (`design/07-radio-model.md:351`) could no longer catch a fixed part that regressed from about 70 to about 200 ms.
  - A Spec asking "≤ 200 ms" would refuse `x3xx`, although a default stream's bound is 145 ms.

**F. Keep 140 ms (the status quo); correct only the measurement and KL-15.** The cheapest.

- Gain: no corrected trial exceeds 118 ms.
- Rejected because:
  - The late-notice path (§6 H1–H4) adds the call's wait after the drain. With H4-like drains, 140 ms holds only for waits up to about 22 ms.
  - So the bound breaks for:
    - 65 536-sample blocks below about 3.4 MS/s;
    - the bottom of the grid with default blocks;
    - without (a), every stream with a Stop booked more than about 100 ms ahead (its wait is 100 ms today).
  - The Mock would then be looser than the hardware on a source-VERIFIED path (invariant 35, `design/vision/11-boundaries-invariants-and-roadmap.md:150`).
- This is still the option to take if the owner judges the race too rare to model (Q1).

## 5. Principles that decide cases

1. **Mock enforces the hardware envelope.** Sources: Vision §13 rule 1 (`03-simulation-mock-and-time.md:75`); §59 (`10-implementation-path-and-testing.md:105`: a Mock looser than the measurement is a defect, a stricter one is acceptable); invariant 35.
   - The Mock restarts at the bound, the worst case.
   - The bound covers every path that is VERIFIED in the hardware's software, even if never observed. This rejects F.
2. **One rule, one implementation.** The wait is defined once, in `x3xx.rs`, next to `DELIVERY_ALLOWANCE_NS` ("one value for both Providers", `x3xx.rs:412-413`), and every user calls it.
   - Today `crates/ezsdr-radio-uhd/tests/common/s9bench.rs:131-134` duplicates it, without the cap.
   - So UR-17's wait and RM-17's term cannot drift apart.
3. **The envelope is a parsed document with exactly five timing members** (RM-20 `:223`). The Kernel does not read `radio.timing.*` by name (Vision `03-simulation-mock-and-time.md:71`), and per-stream values do not enter the envelope. This rejects B and C.
4. **The compare checks like against like** (RM-35 `LowerBound`, `:351`).
   - The record's measured value for the key is the measured fixed part: restart-after-resume less its stream's w. `compare` stays generic and unchanged.
   - The estimate must measure from the real resume: (b).
5. **Integer time at a rational rate** (Vision §15, `03-simulation-mock-and-time.md:137`).
   - w is ⌈block_len · num / den⌉ root ticks, plus the allowance in ticks rounded up, capped by the cap in ticks.
   - A bound never shrinks by rounding.
   - The harness and the S4 and S9 tools call the same function with a 1 ns root.
6. **A bound holds in every case a user can reach.** If a Provider can wait longer than the term the bound adds, the Provider changes, not the bound. This is (a).
7. **Derive what the mechanism fixes; measure only the rest.**
   - w is UHD's code path (VERIFIED).
   - G is measured (drain + 50 ms + latency under load), provisional (KL-15).
   - The difference between RM-17's w and RM-25's "one receive call" is deliberate:
     - RM-17's w is the timeout uhd-rx passes, based on the block.
     - RM-25's call is the call's length: the longer of the block and the packet (`design/18-uhd-radio.md:369`).
     - They differ only for blocks under 1 996 samples.

## 6. Hardware evidence

- **H1 (VERIFIED). UHD reads the overrun notice only after waiting for a packet.** In `include/uhdlib/transport/rx_streamer_zero_copy.hpp`:
  - It first polls with a 0 timeout (`:212`).
  - On `TIMEOUT`, if `_stopped_due_to_overrun` is not set, it waits `_get_aligned_buffs(timeout_ms)` (`:214-225`). The comment at `:218-224` names the not-yet-notified case.
  - Only then, if the flag is set: `_handle_overrun()` (`:232`) and `ERROR_CODE_OVERFLOW` (`:235`).
  - The flag is an atomic set by `set_stopped_due_to_overrun()` (`:149-152`, `:383`). It does not wake the wait, which is `xport->get_recv_buff(timeout_ms)` (`include/uhdlib/transport/get_aligned_buffs.hpp:72-73`).
- **H2 (VERIFIED). The timeout applies per packet and is truncated to whole milliseconds.**
  - `timeout_ms = static_cast<int32_t>(timeout * 1000)` (`rx_streamer_impl.hpp:154`) is passed to each `_recv_one_packet` (`:176-182`).
  - An error mid-call is cached and the partial samples are returned (`:184-187`).
  - uhd-rx passes UR-17's wait as `timeout` (`crates/ezsdr-radio-uhd/src/uhd.rs:1050`, `timeout.as_secs_f64()`; `rx.rs:263-281`).
- **H3 (VERIFIED). How the restart is requested.**
  - `_handle_overrun` posts `ACTION_KEY_RX_RESTART_REQ` unless the last stream command was a stop (`rfnoc/rfnoc_rx_streamer.cpp:179-187`).
  - The radio restarts at `get_time_now() + OVERRUN_RESTART_DELAY` (`rfnoc/radio_control_impl.cpp:48`, `:105-125`, `:117`).
- **H4 (VERIFIED). The overrun notice travels apart from the data.** It is an async `rx_event` action posted on `ERR_RX_OVERRUN` (`radio_control_impl.cpp:1331-1341`), and it sets the flag (`rfnoc_rx_streamer.cpp:330`).
- **What H1–H4 imply (VERIFIED).**
  - If the notice reaches the streamer after the reader's zero-timeout poll, UHD returns the overflow and requests the restart one full wait later: restart ≈ (end of the drain) + timeout + 50 ms + ε.
  - With no cut pending, the timeout is UR-17's no-cut wait. So the extra is exactly one no-cut wait, truncated to whole ms (H2). That is w.
  - **The allowance is needed in the term** because it is part of the timeout uhd-rx passes (`rx.rs:840-842`, `:545-559`). A term based on the block alone would be a second definition and would fall 3 ms short of the passed timeout.
- **H5 (VERIFIED). A pending cut can make the wait 100 ms today.**
  - The wait is min(cut + span − now, 100 ms) (`rx.rs:552-557`); `ur_25_largest_aligned_cut_is_safe_in_rx_owner` asserts 100 ms for a far cut (`rx.rs:3907-3915`).
  - So in the race, a stream with a Stop booked about 100 ms or more ahead waits 100 ms, not w. Hence (a).
  - Before the cut, (a) only shortens waits: the loop re-reads the plan more often, which RM-16 already allows ("a cut booked during the wait cuts this block too", `rx.rs:262`).
  - At and past the cut, nothing changes (`ur_25_a_stream_silent_before_e1_switches_before_e2`, `rx.rs:3919-3950`).
- **H6 (INFERRED). How rare the race is.**
  - It needs the notice to arrive later than the reader takes to drain what was buffered: about 6.1 M samples, which takes 20–40 ms on a quiet host and up to about 90 ms under H4 (KL-7, `KNOWN_LIMITATIONS.md:66`).
  - No S4 trial could show it (§2, P4).
  - It can happen when the reader resumes just after the overrun on a loaded host. How often is unknown.
- **H7 (bench records VERIFIED; the corrected values INFERRED). Restart after the resume.**

  | condition | raw medians | corrected medians | corrected maximum |
  |---|---|---|---|
  | quiet, default blocks, both boards (2026-11-30) | 68.1–73.9 ms | 68.0–68.9 ms | 70.2 ms |
  | quiet, 65 536 blocks, #1 (2026-12-02) | | 66.2–67.4 ms | 69.5 ms |
  | H4, default blocks, #1, 1–100 MS/s (2026-12-02) | | 90.4–93.7 ms | 117.76 ms (raw 117.957 ms, at 25 MS/s) |

  - G = 140 ms comes from owner decision D5 (`plan/phase8/reviews/4b-briefs.md:21`): the 2026-11-16 H4 raw maximum of 139.111 ms at 1 MS/s (`plan/phase8/reviews/stage4-proposal.md:96`), rounded up.
  - That raw maximum carries about 5 ms of the same offset, so the corrected value is about 134.1 ms (INFERRED).
- **H8 (the brief's question). Does the extra delay equal one no-cut wait?**
  - In the 2026-12-02 data, there was no extra delay to explain (§2, P1–P2). The "157.8 − ~68 ≈ 90 ms" is the estimate's 85.8 ms offset less about 2 ms.
  - In the mechanism, yes: exactly the timeout passed. With (a) that is at most w, truncated to whole ms (H2).

## 7. Check against existing promises

| Promise | What it says today | Changes? |
|---|---|---|
| RM-17 (`design/07-radio-model.md:190-195`) | restart at the latest G after r | Yes: "G plus the stream's **receive wait** after r. The wait is the Provider's: its spec states it, and a Mock profile emulating a device states that device's. On `x3xx`, `ezsdr_radio::x3xx::rx_wait`: one `radio.rx.block_len` block at the stream's rate plus the delivery allowance, at most 100 ms; on `ideal`, 0." This mirrors RM-25's ready-instant wording (`:271`). The Test line gains the pin test (§8). |
| RM-6 (`:86`) | "the overflow restart gap" | Wording only: "…its fixed part (RM-17)". The matcher sentence stays, so a constraint bounds G (Q2). |
| RM-4 row (`:72`), RM-20 (`:223`) | int; five members | Stay. The field's doc comment regenerates the schema description. |
| RM-35 / `LowerBound` (`:351`, `:359`) | p ≥ m | Stays. The measured value's meaning moves into UR-34's overflow group (below). |
| §2 evidence (`design/07-radio-model.md:20`, `design/18-uhd-radio.md:27`) | the restart is requested when the streamer returns the overflow | Adds the late-notice path (H1–H4, VERIFIED, not observed): "hence RM-17's receive wait". |
| §6 row `s4a_x3xx_values_are_the_measured_ones` (`design/07:432`; `crates/ezsdr-radio/tests/channels.rs:731`) | G = 140 ms | Stays. A new row for the wait pin is added. |
| RM-25 (`design/07:271`) | readiness = one receive call (block or packet) + allowance | Stays (the difference is explained in §5.7). |
| MR-3 (`design/09-mock-radio.md:50-57`, `:61-77`) | the `x3xx` terms; `ideal`'s zeros | Adds a row: "the receive wait (RM-17): the UHD Module's UR-17 wait through `x3xx::rx_wait`, 5 ms at 1 MS/s", and `ideal`: 0. |
| MR-21 (`design/09:160`) | `k_g` at or after f + gap | Becomes f + gap + the receive wait. |
| MR test rows (`design/09:189`, `:312-331`, `:388`) | literals from 140 000 samples at 1 MS/s | Shift by 5 000: 145 000; 146 000; 154 000 with 155 000; and so on. |
| UR-17 (`design/18:280`) | no-cut wait; with a cut, cut + span − now; 1–100 ms | No cut: the function. With a cut: the lesser of that and cut + span − now. At least 1 ms (the 100 ms cap is inside the function). |
| UR-18 (`design/18:298`) | the timer and the profile's bound are two quantities | Stays, adding: "the bound is G plus UR-17's wait; on a late notice the timer starts one wait later (§2)". |
| UR-33 FakeDevice (`design/18:480`, `:484`, `:758`) | the fake skips G | Skips G plus the wait of the call that finds the overflow, for both a scripted overflow and a reader behind. |
| UR-34 B5 and the overflow group (`design/18:507`, `:520`) | value = the largest restart-after-resume; S4 lines against the profile's value | Value = the largest restart-after-resume less its stream's wait. S4 lines judge each cell against G + w. The stall builder records the resume instant. |
| §3 (`design/18:63`) | allowance 3 ms | Stays. |
| EA-* (`design/16-easy-api.md`) | no promise on the restart bound; the test row `:205` spaces faults past the gap | Stays. |
| KL-15 row (`KNOWN_LIMITATIONS.md:230`) | "140 ms (provisional)" and the INFERRED 65 536 clause | Rewritten (Q3, §7a). |
| KL-7 Also (`:66`), KL-8 When (`:72`), `:385` | drain and restart figures from default-block runs | Stay. They are default-block numbers whose offset is at most 5 ms, and they are already marked high-side. |
| Vision §13 (`03-simulation-mock-and-time.md:65`, `:75`) | "a restart gap … which the profile bounds: RM-17" | Stays (RM-17 holds the normative text). |
| `python/tests/test_easy_api.py:686` | docstring "x3xx's restart gap is 140 ms" | Text only. The 300 ms spacing still exceeds 145 ms. |

### 7a. Draft text for the KL-15 row (owner, Q3)

> | `overflow_restart_gap_ns` | 140 ms (provisional), plus the stream's receive wait (one block at the stream's rate and 3 ms, at most 100 ms; RM-17): 145 ms at 1 MS/s and 143.2 ms at 10 MS/s with the default 2 000-sample block, 208.5 ms with 65 536 samples at 1 MS/s, at most 240 ms | *(the quiet, H4 and 2026-11-30 text as today)*; 65 536-sample blocks on #1, 2026-12-02, 1–200 MS/s, 20 trials a cell: the restart came about 66–67 ms (median) after the reader resumed. The published 157.8 ms at 1 MS/s counted from the first sample, 90.8 ms before the stall began (INFERRED from the code; the tools now measure from the recorded resume). UHD reads an overrun one receive wait late if its notice reaches the streamer after the reader's poll (UHD 4.10 source; never seen on the bench); the wait term covers it. INFERRED: H4 at 20 trials, two channels, other boards. The USRP usually comes back sooner; the Mock plays the bound, so a Mock Run loses about twice what a quiet X310 loses. A cell above its bound goes back to the owner |

## 8. Implementation outline, risk, and the tests a rule change must turn red

**Risk.** The step is risky under AGENTS §9 step 1 for two reasons: it changes a deadline (the wait before a cut), and it changes the boundary between the fake and the hardware (the fake's restart). So the brief needs the operation sequences, a test plan, and Sol's plan review.

**Production (6 files)**

1. `crates/ezsdr-radio/src/x3xx.rs`:
   - `RX_WAIT_MAX_NS = 100_000_000`, moved from uhd-rx's private `RECV_TIMEOUT` (`rx.rs:144`);
   - `rx_span` = ⌈block · ratio⌉ + allowance;
   - `rx_wait` = min(span, cap).
   - Integer, in root ticks; the caller supplies ns → ticks, rounding up. The exact signature is the implementer's, but no caller may re-derive the formula.
2. `crates/ezsdr-radio/src/lib.rs:554-555`: the doc comment, then regenerate `schemas/radio/envelope.v1.json`.
3. `crates/ezsdr-radio-uhd/src/provider/rx.rs`:
   - `quiet_span` (`:840-842`) calls `rx_span`;
   - `recv_timeout` (`:545-559`) uses `rx_wait` with no cut, and min(cut + span − now, `rx_wait`) with one: change (a);
   - the stall hook (`:252-260`) writes its `rx_stall` row after the sleep, with `"resumed": core.now()`: change (b).
4. `crates/ezsdr-radio-uhd/src/device.rs`: the fake's restart adds the call's `timeout` (scripted at `:2097-2104`, behind at `:2137-2146`; doc comment at `:284`).
5. `crates/ezsdr-mock-radio/src/lib.rs:770-773`: target = f + gap + wait.
6. `crates/ezsdr-mock-radio/src/profile.rs:143-156`: `rx_wait(ratio)` next to `rx_call_samples` and `delivery_allowance_ns` (`x3xx`: the function with `BLOCK_LEN`; `ideal`: 0).

**Tools and tests**

- `crates/ezsdr-radio-uhd/tests/common/measurement.rs`:
  - the estimate `:2592-2620` and its caller `:2676-2690` read the resume row;
  - `overflow_value` `:2785-2801` subtracts w;
  - the rule strings `:3072-3073`;
  - the tests `:4410` and `:4647`.
- `crates/ezsdr-radio-uhd/tests/common/s4bench.rs`: `s4_bound_ns` per cell `:563-566`, `bound_line` `:712-723`, the tests `:1000-1084`.
- `crates/ezsdr-radio-uhd/tests/common/s9bench.rs`: `s9_span_ns` `:131-134` becomes the function; the test `:1486`. S9 verdicts do not change: where the cap binds, the window already saturates to 0.
- `crates/ezsdr-radio-uhd/tests/fake.rs`: the S9 plans' restart (`:4184`, `:11709`, `:11754`, `:11774`), `:7637`, `:12476`.
- In `crates/ezsdr-radio-uhd/src/`:
  - `provider/rx.rs` tests `:3907-3915` and `:4189-4215`;
  - `provider/rx/differential.rs:41-44`;
  - `device.rs` tests `:2557`, `:3083`, `:3127`.
- `crates/ezsdr-mock-radio/tests/`:
  - `mock_radio.rs` (`:111` and its uses; `:3166`, `:3377`, `:3536`);
  - `mock_layout.rs:44-47`;
  - `timeline.rs:201-204`;
  - `mock_channel/s4a.rs:33-36`.
- `crates/ezsdr-acceptance/tests/`: `v58.rs:16-24`, `uhd.rs:613-616`, `parity.rs:1123-1170`.

**Documents.** `design/07`, `design/09` and `design/18` (with a Changes row in each), `KNOWN_LIMITATIONS.md`, `python/tests/test_easy_api.py:686`, and `plan/maintenance/tools/mutations.json`.

**Mutation rows to retarget.** The search was `overflow_restart_gap|restart_gap_ticks|recv_timeout|quiet_span|s9_span_ns|s4_bound_ns|restart_after_resume_estimate|stall_at|gap_ns =` over `mutations.json`.

- It hit N108-10, N108-11, N108-12, N108-15, N108-16, N126-M02, J292, P795, P796, P801, C7-304, C7-305, N51-3C2-03 and N51-3C2-13.
- The governance rows N51-3C2-03 and N51-3C2-13 match `recv_timeout` in an unrelated wall-clock check, so they stay.
- New rows to add:
  - the cap in the function;
  - the allowance term;
  - (a)'s minimum;
  - the Mock's `+ wait`;
  - the fake's `+ timeout`;
  - the harness's `− w`;
  - the resume field.

**Sequences for the brief, each with its expected result:**

1. **No cut, default block.** An overrun at 1 MS/s with 2 000-sample blocks:
   - MockRadio restarts at f + 145 ms (145 000 samples);
   - the UHD Module on the fake restarts at the cursor + 145 ms;
   - parity reports them equal.
2. **Long block.** The same on the fake with 65 536-sample blocks: 208.536 ms.
3. **A Stop booked far ahead.** An overrun with a Stop booked 1 s ahead:
   - uhd-rx's wait is 5 ms, not 100 ms;
   - the fake restarts at r + 145 ms, not r + 240 ms.
4. **Unchanged behaviour at a cut.** A cut reached while silent: 5 ms at the cut, and the 1 ms floor past it.
5. **ideal.** An overrun on `ideal` loses nothing (`k_g = k_f`).
6. **The record.** At 10 MS/s, a restart of G + w passes, and G + w + 1 ns is the one violation.
7. **S4 on the fake.** S4 at 65 536 blocks and 1 MS/s:
   - the restart-after-resume from the recorded resume is G + w, within 1 ms;
   - the D5 line reads "at or below" at G + w and "above" at G + w + 1 ms.

**Tests that must turn red when any term of the rule changes (no hardware)**

| Test | What it books |
|---|---|
| new `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`. Not in `crates/ezsdr-radio/tests/channels.rs`, which 8b-4 edits. | Literals: 145, 143.2, 208.536 and 240 ms, and `ideal` 0. It pins G, the allowance, the cap and the rounding. |
| `ur_17_the_receive_wait_without_a_cut_is_one_block_plus_the_allowance` (`rx.rs:4189`) | 5, 68.536 and 100 ms, now through the function. |
| `ur_25_largest_aligned_cut_is_safe_in_rx_owner` (`rx.rs:3907`), with its expectation changed, plus a new far-cut wait case | (a): w, not 100 ms. |
| `mr_21_overrun_shape`, `mr_20a_…`, `mr_21_a_restart_booked_after_an_overrun_starts_at_its_origin` (`mock_radio.rs:3377`, `:3166`, `:3536`), plus a second-rate case | 145 000 samples at 1 MS/s, 1 432 000 at 10 MS/s; `ideal` loses 0. |
| `ur_33_the_fakes_overflow_restart_begins_with_the_head` (`device.rs:3127`) | the scripted and behind restarts at G + the call's wait. |
| `vh_8_*` (`parity.rs:1129-1170`) | the Mock and the fake agree at G + w. |
| `an_overflow_group_with_synthetic_evidence_is_compared_in_a_hardware_record` (`measurement.rs:4647`) | Both sides of G + w at 10 MS/s. Today's G + 1 case would pass under the formula, so this test turns red. |
| `s4_decisions_*` (`s4bench.rs:1000-1084`) | Both sides at two (block, rate) cells. |
| `s4_overflow_trial_with_a_65536_block_reaches_a_complete_trial_on_the_fake` (`fake.rs:12476`) | The value equals G + w(65 536, 1 MS/s). |
| `s9_window_and_span_come_from_the_block_the_rate_and_the_restart_delay` (`s9bench.rs:1486`) | A case where the cap applies. |
| the estimate's unit test (replaces `measurement.rs:4410`) | The resume taken from the row; no row means Incomplete. |

**Hardware tests whose expectations come from this rule** (AGENTS §9 "Hardware tests and bench values"):

| `#[ignore]` test | Expectation from the rule | Its FakeDevice rehearsal |
|---|---|---|
| `hw_s4_overflow_gap` (`crates/ezsdr-radio-uhd/tests/hardware.rs:4103`) | each cell's D5 bound line, G + w(block, rate) | the `s4_decisions_*` tests (both sides) and `fake.rs:12476` |
| `hw_measurements_record` (`hardware.rs:2346`), overflow row | `LowerBound` G ≥ max(restart − w) | `measurement.rs:4647` (both sides) |
| `hw_s9_restart_booked_after_an_overflow` | the booking window's wait (UHD's 50 ms is not this rule) | `s9bench.rs:1486`; `fake.rs:11706` |
| `hw_b5_overflow` (`hardware.rs:135`) | none (it prints only) | — |

## 9. What the choice makes impossible later

1. **The key's meaning is fixed as G.** An exact per-stream constraint would need a new key. After the freeze, the meaning cannot change back.
2. **The Mock cannot play a typical restart.** It plays the worst case, as today, larger by w.
3. **RM-17 depends on a receive wait that the Provider states.** A future Provider must state one: 0 if its reads never wait before reporting an overrun, as RM-25 already requires for its ready instant.
4. **With (a), uhd-rx can never wait longer than w before a cut** without widening the bound. Any change to UR-17's wait moves RM-17's bound with it. That coupling is intended, and the pin test shows it.
5. **A record's value for the key depends on the block length it was measured at.**
   - Records do not carry the block length: conditions carry rates only (`crates/ezsdr-radio/src/measurement.rs:78-104`).
   - So a record made at a non-default block cannot be interpreted until block length is added to conditions. That addition is additive.
   - The committed 2026-11-30 records hold raw values (73.4–75.0 ms) that include w and the offset. They stay valid because they are conservative.
6. **The Manifest does not describe w** (allowance and cap are spec constants). Recording it is additive later.

## 10. Interaction with 8b-4 (and 8b-5, #73)

| File | This item | 8b-4 (`work/8b4`: 9dc4f867, e3e3e156, plus uncommitted work) | 8b-5 (planned: Mock multi-device, RM-28; `plan/phase8b/01-device-bundle.md:440`) | #73 S2–S4 (`plan/phase8/53-capture-in-memory.md:25`) |
|---|---|---|---|---|
| `crates/ezsdr-radio/src/x3xx.rs` | the function and the cap | edits | — | — |
| `crates/ezsdr-radio/src/lib.rs` | a doc comment | — | — | — |
| `crates/ezsdr-radio-uhd/src/provider/rx.rs`, `src/device.rs` | the wait, (a), (b); the fake's restart | — (a later two-fake rig may touch `device.rs`) | — | — |
| `crates/ezsdr-mock-radio/src/{lib.rs,profile.rs}` | the target and the wait | — | likely | — |
| `crates/ezsdr-mock-radio/tests/mock_radio.rs` | literals | edits | likely | — |
| `crates/ezsdr-radio-uhd/tests/fake.rs` | rehearsals | edits (+230, uncommitted too) | — | — |
| `crates/ezsdr-radio-uhd/tests/common/{measurement,s4bench,s9bench}.rs` | yes | — (8b-4 edits `common/mod.rs` and `set_time.rs`) | — | — |
| `crates/ezsdr-acceptance/tests/{v58,uhd,parity}.rs` | helpers | — | possibly | — |
| `design/07`, `design/18` | the RM and UR text | edits (RM-28, RM-32, RM-39; +56 lines in 18) | `design/07` RM-28 | — |
| `design/09` | MR-3, MR-21, rows | — | likely | — |
| `KNOWN_LIMITATIONS.md` | KL-15 | KL-50 lands with 8b-4 (decision (4), `bench-results.md:499`) | — | possibly |
| `plan/maintenance/tools/mutations.json` | rows | edits | yes | yes |
| `python/tests/test_easy_api.py` | a docstring | — | — | S4 (Python) may touch it |

**Recommended order.**

- Start after 8b-4 lands. The two share `x3xx.rs`, `fake.rs`, `mock_radio.rs`, `design/07`, `design/18`, `KNOWN_LIMITATIONS.md` and `mutations.json`.
- Start after #73, as the owner set ("流れ 2 の #73 の後"). #73 shares only `mutations.json` and perhaps the Python tests.
- Not at the same time as 8b-5, which shares the Mock's `lib.rs`, `design/07`, `design/09` and `mock_radio.rs`.
- So: lane 2 after #73 if lane 1 is not then in 8b-5; otherwise queue it behind 8b-5.

## Owner questions

1. **Q1.** Decision (1)'s bench premise does not hold: the 157.8 ms was the estimate's offset, and the restart after the actual resume was about 67 ms at 65 536 blocks. Keep the formula, now justified by UHD's late read of one receive wait (VERIFIED in the source, never observed)? Or keep 140 ms with a KL note (F)? **I recommend keeping the formula (A).**
2. **Q2.** Under the formula, a Spec constraint on `radio.timing.overflow_restart_gap_ns` bounds only the fixed part (140 ms on `x3xx`), not a stream's whole bound. Accept this? **I recommend accepting: no Spec uses the key today, and a per-stream key can be added later.**
3. **Q3.** Rewrite KL-15's row with the formula, its examples, the corrected 65 536 result and the late-read note? (Draft in §7a.) **I recommend yes.**
4. **Q4.** Accept that a Mock overrun loses the wait as well: 145 ms instead of 140 ms at 1 MS/s, and up to 163.4 ms at the bottom of the `x3xx` receive grid? This follows from Q1. **I recommend accepting.**
5. **Q5** (orchestrator-decidable; listed for visibility). Should S4 and the record's overflow group measure from the recorded resume instant? The published raw rows stay, and the 2026-12-02 README and `bench-results.md:492` get a one-line correction note. **I recommend yes.**
6. **Q6** (orchestrator-decidable; listed for visibility). Should uhd-rx's wait with a cut pending be capped at the no-cut wait before the cut, change (a), so that the bound holds for streams with a Stop booked ahead? **I recommend yes.**

---
## Orchestrator log
- 2026-12-02: draft read by the orchestrator. Premise of owner decision (1) refuted (§2): brought back to the owner at once (AGENTS §9). Q1 asked first; Q2–Q4 follow one at a time; Q5, Q6 decided by the orchestrator (yes, yes) unless the owner reverses.
- Q1 (owner, 2026-12-02): recommendation adopted — keep the formula G + w, justified by UHD's late read (source), not the bench rise.
- Q2 (owner, 2026-12-02): accepted — a Spec constraint on the key bounds G only.
- Q3 (owner, 2026-12-02): KL-15 row rewritten along §7a (wording refined after Fable and at implementation).
- Q4 (owner, 2026-12-02): accepted — a Mock overrun loses G + w (145 ms at 1 MS/s, up to 163.4 ms at the bottom of the grid).
- Q5, Q6: decided by the orchestrator — yes to both ((b) measure from the recorded resume instant, with a one-line correction note on the 2026-12-02 records; (a) cap uhd-rx's wait with a cut pending at the no-cut wait).
- Next: Fable 5.2 adversarial review of the chosen direction (AGENTS §9 step 0).
- Fable 5.2 review (fable-review.md; claude-fable-5-2, ~164k subagent tokens, ~8.5 min): premise check sound; M1 (one wait is not a bound of the late read: wording), M2 (w block-based only because uhd-rx passes a block-long per-packet timeout; Mock looser than the USRP bound at long blocks); best alternative P: w = one packet + allowance. Q1's w reopened to the owner.
- Q1' (owner, 2026-12-02): alternative P adopted — w = one packet (min(block_len, rx packet)) + 3 ms allowance, at most 100 ms; uhd-rx's no-cut wait the same; (a) kept; KL wording per M1.
- KL-15 numbers (owner, 2026-12-02): print only the verified limit now (≤ 92 ms at 1 MS/s, 65 536 blocks); medians after one re-run with (b) at the next bench (~9 min).
- Bench cell (owner, 2026-12-02): one S4 cell with a small recv_buff_size at the next bench. Direction settled; next: test plan / brief after #73 (lane order: 8b-4 → #73 S2–S4 → this).

---- fable-review.md

# Adversarial review: `overflow_restart_gap_ns` = G + w (design.md, 2026-12-02)

Reviewer: Fable 5.2 (`claude-fable-5-2`), read-only, on `main` at `3250af87`. UHD paths are relative to `/root/tmp/uhd-4.10.0.0/host/lib` in the image `ezsdr-v4-dev:uhd4.10` (docker was available; every UHD claim below was read there). **VERIFIED** = read in the code, the UHD source or a bench record. **INFERRED** = derived.

## Verdict

- The premise check (§2) is sound: the 2026-12-02 rise is the estimate's offset, and no late read happened in those trials.
- The late-read path (H1–H4) is real.
- Two things in the chosen direction do not hold:
  - **M1.** "The extra is exactly one wait" is not a bound. The source allows any number of waits, and one more packet interval with two channels. G + w covers the first wait only.
  - **M2.** w depends on the block length only because uhd-rx passes a block-long timeout to a wait that UHD applies per packet. Shortening that wait removes the block length from the bound. The design changes the Provider for the cut case (a) and the bound for the no-cut case; the same principle decides both.
- Best alternative: **P** (below). Keep the owner's formula G + w, but w = one *packet* at the stream's rate plus the allowance. The 208.5 ms and 240 ms rows disappear; the default-block rows stay as the owner accepted them.

## 1. The premise check (design §2)

| Claim | Result |
|---|---|
| The estimate counts from the first sample: `gap_end − (first + (after + stall)·rate)` | VERIFIED, `crates/ezsdr-radio-uhd/tests/common/measurement.rs:2592-2620` |
| The stall timer starts when the first block is received, and fires at the top of a turn | VERIFIED, `crates/ezsdr-radio-uhd/src/provider/rx.rs:807-811`, `:252-260` |
| The offset model: 4.988 ms at 2 000 samples and 90.816 ms at 65 536 samples, 1 MS/s; Δ = 85.828 ms | VERIFIED: I recomputed it (10 MS/s: 0.597 and 11.375 ms; 25 MS/s: 0.198 and 3.391 ms) |
| The table's medians | VERIFIED from `bench/2026-11-30-4b/results/trials.jsonl` and `bench/2026-12-02-4b/results/trials.jsonl` (1 MS/s: 73.895 → 157.775 ms, max 158.857; H4 max 117.957 ms at 25 MS/s) |
| P1: no late read at 1 MS/s | VERIFIED, and stronger than the draft states. The resume cannot come before first + 65.868 ms + after + stall, so the true restart-after-resume is at most 157.775 − 65.868 = 91.9 ms (93.0 ms for the maximum). A late read would give about 68 + 68.5 = 136 ms. Any error in the model's grid term moves the resume later and only strengthens this. |
| P1 at 10 MS/s | VERIFIED but thin: at most 71.5 ms against about 77.5 ms with a late read. At 25 MS/s and above the data cannot tell; P4 carries those cells. |
| P2: corrected medians 66.2–67.4 ms | INFERRED, and the model is incomplete: see m3. |
| P4: the notice had seconds to arrive | INFERRED, consistent with the records: the overrun came 6.1 s into the 20 s stall. |

The conclusion "the bench did not show a late read" stands.

## 2. The new justification (design §6)

| Claim | Result |
|---|---|
| H1: zero-timeout poll, then a full wait when the flag is not set, then the flag is read | VERIFIED, `include/uhdlib/transport/rx_streamer_zero_copy.hpp:212-236`; the flag is an atomic that wakes nothing (`:149-152`, `:383`) |
| H2: the timeout is per packet and truncated to ms | VERIFIED, `include/uhdlib/transport/rx_streamer_impl.hpp:154`, `:157-158`, `:176-182` |
| H3: restart request, radio time + 50 ms | VERIFIED, `rfnoc/rfnoc_rx_streamer.cpp:179-187`, `rfnoc/radio_control_impl.cpp:48`, `:105-125` |
| H4: the notice is an async message, apart from the data | VERIFIED, `radio_control_impl.cpp:1331-1341`, `rfnoc_rx_streamer.cpp:299-330`. It is handled on the control endpoint's own thread (`rfnoc/chdr_ctrl_endpoint.cpp:39`, `recv_worker` `:123`), at the default scheduling policy. |
| "The extra is exactly one no-cut wait" | **Not VERIFIED: M1.** |
| The allowance belongs in w | VERIFIED: it is part of the timeout passed (`rx.rs:545-559`, `:840-842`). |
| H5: a far cut makes the wait 100 ms today | VERIFIED, `rx.rs:552-557`, `:3907-3915` |
| H6: the race is rare | INFERRED, and specific to the bench host: m4. |

Other paths I checked:

- **N devices (8b).** Each stream's receive calls go to one leaf device (`crates/ezsdr-radio-uhd/src/bundle.rs:337-338`), so no streamer spans devices and no wait chains across them. VERIFIED for the routing; INFERRED that more control-endpoint threads do not change the notice's latency.
- **A stop before the restart.** If the last stream command is a stop, UHD requests no restart (`rfnoc_rx_streamer.cpp:181`, `:325-330`). The cut ends the segment (RM-17, `design/07-radio-model.md:192`), so the bound is not in play. VERIFIED.
- **A reopen or a retune inside the gap.** Not checked.

## 3. Findings

### Major

**M1. One wait is the first step of the late read, not its bound.**

- Evidence (VERIFIED):
  - If the flag is still unset after the wait, `recv` returns a plain timeout (`rx_streamer_zero_copy.hpp:225-245`).
  - uhd-rx does nothing on a timeout with no cut pending, short of 1 s of silence (`rx.rs:637-649`), and calls again. The next call polls, finds the flag unset, and waits a full timeout again.
- Sequence (one channel): the reader finishes the drain at D. The notice is handled at D + 2w + ε.
  - Call 1 returns a timeout at D + w. Call 2 waits to D + 2w.
  - Call 3 returns the overflow at once; the restart is at about D + 2w + 50 ms.
  - With an H4-like drain (the design's own condition for rejecting F), that is r + G + 2w: above the bound.
- Sequence (two channels, overrun on the second): `get_aligned_buffs` waits the timeout per channel in turn (`include/uhdlib/transport/get_aligned_buffs.hpp:59-73`). The first channel still streams, because the stop that the notice posts has not been posted yet (`rfnoc_rx_streamer.cpp:312-317`). So the call waits up to one packet interval for channel 0 and then a full timeout for channel 1: w plus up to 1 996 samples' time. INFERRED from the source; KL-15 already lists two channels as INFERRED.
- How likely is "more than one wait"?
  - At an overrun the host holds a full flow-control window: about 6.1 M samples on the bench host (the records' overrun instant times the rate, at every rate). INFERRED.
  - So the race needs the notice later than the drain: about 17 ms quiet (68 − 50), 40–68 ms under H4.
  - Given a notice that late, nothing says it is not 3–5 ms later still, and w is 3.02–5 ms for default streams.
- Consequences:
  - Principle 1 as written ("the bound covers every path VERIFIED in the source") does not separate A from F. A covers a notice up to one wait late; F covers none; E covers up to 100 ms. The difference is of degree.
  - The sentences "the extra is exactly one no-cut wait" (§6), "the wait term covers it" (§7a, KL-15) and the planned §2 evidence line in `design/07` and `design/18` are too strong.
- Fix: say what is covered. "A notice handled up to one receive wait after the reader has read the buffered samples; a later notice, and the second channel's packet wait, are INFERRED (KL-15)." No design change is needed for this alone.

**M2. w depends on the block only because uhd-rx passes a block-long wait to a per-packet timeout.**

- Evidence (VERIFIED):
  - UHD applies the timeout to each packet (H2). UR-17 already says so for the one-packet mode (`design/18-uhd-radio.md:280`).
  - uhd-rx passes one *block* plus the allowance (`rx.rs:840-842`). For a 65 536-sample block that is 33 packets' time for each packet.
  - A timeout with no cut pending is harmless (`rx.rs:637-649`), so a shorter wait costs only loop turns while the stream is silent.
  - `Device::rx_packet_samples` already exists (`crates/ezsdr-radio-uhd/src/uhd.rs:1030`; used at `provider/control.rs:203`).
- Sequence: a Spec at 390.625 kS/s; the UHD binding has `block_len` 65 536 (KL-7's measured configuration).
  - Under A, the USRP's bound is 240 ms, and in the race UHD really sits in a 100 ms wait.
  - MockRadio has no `block_len` (always 2 000, `design/09-mock-radio.md:71`), so the same Spec on the Mock loses 148.1 ms.
  - The Mock is 92 ms looser than the hardware bound for the same Spec. That is the reading of invariant 35 the design uses to reject F.
- Also: `block_len` is "a Provider-interpreted hint" (`design/18-uhd-radio.md:174`). A makes a hint a term of RM-17, a Vocabulary rule.
- The design applies "if a Provider can wait longer than the term, the Provider changes, not the bound" (§5.6) to the cut case only. It applies to the no-cut case as well. See alternative P.

### Minor

- **m1. Subtracting w weakens the compare at long blocks.**
  - §4 rejects E because 240 ms could not catch a fixed part that regressed to 200 ms. Under A, the 65 536-sample cell at 1 MS/s has the same blind spot: S4's line reads "at or below" up to 208.5 ms, and the record's value is 200 − 68.5 = 131.5 ≤ 140.
  - The default-block cells still catch it, so this is minor.
  - Simpler: do not subtract. Report three ranges: at or below G; between G and G + w ("late read seen, within the bound"); above. The first late read ever seen is then flagged, not absorbed. Under P, w is at most 5 ms at 1 MS/s and above, and the question nearly disappears.
- **m2. A record cannot be read without its block length** (the draft's §9.5 says so: `crates/ezsdr-radio/src/measurement.rs:78-104` carries rates only). Under P the block length drops out and nothing needs adding.
- **m3. The "66–67 ms" figures are model output, not measurements.**
  - The model leaves −1.2 to −2.3 ms in every cell.
  - The overrun came later in the long-block runs by about 90–135 k samples at 1–100 MS/s (and 0 at 200 MS/s), after the offset is removed. That is 1.4–2.1 blocks at every rate, so it is a sample count, not a time. Unexplained (VERIFIED in the records; the cause is unknown).
  - KL-15 should print what is VERIFIED: "at most 92 ms after the resume at 1 MS/s, so no late read". The medians belong in KL-15 after a re-run with change (b): one cell, about 9 minutes.
- **m4. "Never seen on the bench" does not transfer to other hosts.**
  - The race needs the notice later than the drain, and the drain is long only because the bench host's buffer holds 6.1 M samples. On a host with a small receive buffer the drain is under 1 ms, and the race may be the normal case. INFERRED.
  - A bench cell could show it: a small `recv_buff_size`, and a stall swept around the buffer's fill time. The owner decides whether it is worth a slot; it would turn the justification from source-only into measured.
- **m5. The fake receives w through a round trip** (ticks → ns in `recv_timeout`, floor; ns → ticks in the fake), while the Mock computes ticks directly, rounding up. I found no rate where the restart sample differs, because the restart rounds up to the lattice. Pin the parity test at a 184.32 MHz clock rate whose 3 ms is a whole number of samples (1.92 MS/s).

### Notes

- **(a) is safe.** Before the cut, `cut + span − now ≥ span`, so the capped wait is always exactly w; only the far-cut 100 ms goes. Past the cut nothing changes. RM-16 and UR-25 hold: `ended` in `rx.rs:641` needs the silence and the instant, not a long wait. UR-17's sentence on reading a `Stop` within one block plus the allowance stays true. VERIFIED by reading; the test at `rx.rs:3907` changes as the draft says.
- **(b) is right**, and m3 is the reason: the model cannot replace the recorded instant.
- **r cannot be observed by a user, and G is rounded from 118–139 ms.** A table to the microsecond (208.536 ms) claims more than the bound knows.
- **Implemented twice.** Under A: `quiet_span` (uncapped) and `rx_wait` (capped) must stay one definition, as the draft says; `s9_span_ns` is today's second copy. Nothing else found.
- **`ideal` and the Mock's injected faults**: no problem found. A second overrun in the gap restarts at f₂ + G + w, as RM-17 says.

## 4. What the chosen direction makes impossible later

Beyond the draft's §9:

- RM-17 would depend on `radio.rx.block_len`, a hint. A later Provider with another block notion, or a Mock `block_len`, changes a Vocabulary bound.
- Any later shortening of uhd-rx's wait (M2) becomes a rule change with literals in three specs, not an internal fix. It is cheaper to do it first.

## 5. Best alternative: P — shorten the wait, keep the formula

- **UR-17.** The no-cut wait becomes one *packet* at the stream's rate plus the allowance: min(`block_len`, the streamer's packet) samples, at most 100 ms. With a cut pending: the lesser of that and cut + span − now, at least 1 ms (this is (a)). `quiet_span`, the end-of-stream silence test, stays block-based.
- **RM-17.** G + w as the owner decided, with w from the same one function. On `x3xx` w no longer depends on the block:

  | rate | w | bound |
  |---|---|---|
  | 1 MS/s | 5.0 ms | 145 ms |
  | 10 MS/s | 3.2 ms | 143.2 ms |
  | 98.04 kS/s (grid bottom) | 23.4 ms | 163.4 ms |
  | any rate, 65 536-sample blocks | as above | as above (not 208.5 or 240 ms) |

- What it removes: the 240 ms row; the Mock/USRP difference in M2; the block length in records (m2) and in recomputing w from the Manifest; most of m1. In the race, a long-block stream really loses 5–23 ms more, not 68–100 ms.
- What it costs:
  - More loop turns while a long-block stream is silent (before a timed start; in the 50 ms restart).
  - A packet more than 3 ms late now cuts a long block short. Default-block streams already live with exactly this margin (2 000 against 1 996 samples).
  - The packet length is a parameter of the function: the Mock passes its profile's 1 996, uhd-rx passes `rx_packet_samples`.
- Not checked: whether UHD caches a mid-call timeout (the draft's H2 and the fake's comment at `device.rs:2148-2150` disagree). It decides only whether a short block is followed by one empty call.
- **A simpler variant for the owner.** With w at most 23.4 ms, one constant (165 ms) would bound every `x3xx` stream. RM-17 keeps today's text, Q2 goes away, the compare is unchanged, and the Mock loses 165 ms where the formula gives 145 ms. Given M1 (the term is the first step of an unbounded race, added to a rounded G), the formula's precision buys little. I would still keep the formula, because the owner has accepted its default-block numbers.

## 6. Points for the owner to reconsider

1. **Q1.** The formula stands, but choose P's w (one packet) over the draft's (one block). It changes the top of the user's table (163.4 ms, not 240 ms) and removes the block length from the contract. Q3's KL text and Q4's numbers follow.
2. **KL-15's wording.** "The wait term covers it" should become "covers a notice up to one wait late". The bound is still empirical: a later notice and two channels stay INFERRED.
3. **KL-15's numbers.** Print the VERIFIED limit (at most 92 ms at 1 MS/s) now, and the medians after one re-run with (b).
4. **Optional bench cell** to see the late read once (m4), before the value freezes.
