# Two-device time-aligned transmit (TX2): measurement design, rev 2

Opus design agent for the orchestrator, 2026-12-09.
- **Sources:** `~/.cache/ezsdr-fixes/2026-12-09-tx2/brief.md`. This is rev 2, after Sol's pre-check FAIL (`sol-review.md`), written to `sol-dispositions.md` (all six adopted). Rev 1 is kept as `design-rev1.md`.
- **What was read:** `main` in `~/local_work/Ez-SDRv4-p10` at `79de6b52`, read-only. Repository paths are relative to that checkout. `/tmp/...` paths are local copies of UHD 4.10 source.

**What changed from rev 1**

| Disposition | Change | Where |
|---|---|---|
| 1 Admission | The selector declares `link_gbps: [10, 10]` once the owner has confirmed both 10 GbE links. A rehearsal books admission at 100 MS/s and refusal at 200 MS/s. | §2, R0, §5 |
| 2 Timing proof | R1 reads each leaf's probe: every scheduled burst's first payload send goes to its own stream on its own device with `at == requested`, and the accepted, timed sends tile the burst through its EOB. An untimed or mistimed payload FAILs whatever the RF shows. The arrival check uses a reference measured on the actual path. | R1, R4 |
| 3 Calibration | A trial now has three slots: both devices, then device 0 alone, then device 1 alone, all in one connect. Code A gets reference runs on the actual path at each rate. The branch delay is measured with device 0 alone on one clock, which replaces rev 1's cross-device swap. The uncertainty U enters R3 and R4. Own-loop numbers are only a cross-check now. | §3, R3–R5 |
| 4 Detection and rehearsal | P3 now has an absolute threshold over measured noise and a cross-code margin measured in the trial's alone slots. The rehearsal's combiner takes the fakes' accepted, emitted samples and an explicit baseline. New rehearsals: A-only, B-only, mistimed, untimed, wrong-stream or flush ACK. New pure test: fractional delay. The estimator is band-limited interpolation, not the parabola. | §3, P3, §5 |
| 5 RF safety | A power budget against the UBX's −15 dBm maximum input, with coherent addition, reverse coupling and a 10 dB margin. A common pad is added and the part ratings are listed. RX2 and both TX channels are bound explicitly. The owner confirms before transmitting and after every rewiring, and nothing is rewired until both processes have exited (KL-49). | §2 |
| 6 Precedence and claim | The order is stated: FAIL, then INCONCLUSIVE, then PASS. A tested refusal is FAIL and is not rerun away. A burst missing from a 100 MS/s trial is that trial's FAIL. Ten opens per cell are an exploratory record only. | §4.3, §4.6 |

**Recommendation**
- **Wiring:** each device's TX/RX port goes through its own pad of at least 30 dB into a 2-way combiner. The combiner's output goes through a common pad into device 0's RX2 (#2 UBX, slot A).
- **The Run:** one Run of the Module over a two-device `Bundle`. Device 0 sends code A and device 1 sends code B, two 1 000-sample PN codes, in three slots of one capture:
  1. both at one instant `at`;
  2. A alone;
  3. B alone.
- **Why this works:**
  - One receiver cancels every receive-side delay.
  - The alone slots calibrate each code on the actual path within the same connect, and measure how much each code leaks into the other's correlator.
  - Reference runs, with device 0 alone, give code A's loop delay on the actual path. They also give the branch difference, on one clock.
  - Each leaf's probe proves that the Module handed every burst to its device at the requested tick.
- **Two rates:**
  - 1 MS/s covers UR-7's whole 10 ms blind spot and the bench-verified ACK window. A whole-sample error there is 200 ticks.
  - 100 MS/s measures the offset in ticks.
- **The verdict:** FAIL on what the Module and the devices own; INCONCLUSIVE when the trial cannot judge; PASS otherwise.

**Rejected alternatives**
- **Each device's own loopback.** The offset between the devices cancels in an own loopback.
- **Rev 1's single burst per device.** It has no same-connect calibration of code B and no measured cross-code level. It cannot show that a device plays the same way with and without the other device playing.
- **Rev 1's cross-device swap across fresh connects.** A change in the timekeeper offset between connects is confounded with the branch difference (Sol #3).
- **Own-loop delays as the cross path's reference.** The 44-sample loops bound UBX TX + UBX RX and OBX TX + OBX RX. They do not bound OBX TX + UBX RX.
- **Parabolic peak interpolation.** It is biased on a band-limited peak: an INFERRED 0.1–0.2 sample, which is 20–40 ticks at 1 MS/s. See https://pubmed.ncbi.nlm.nih.gov/18238424/.
- **A splitter into both RXs.**
- **Receiving on device 1.**
- **A third X310.** It runs a UHD 4.7 FPGA.
- **Raw UHD.**
- **A 200 MS/s cell.** RM-32 refuses it.
- **Repeat bursts.**

## 1. What the test must show a user, and what it does not claim

**Claim.** The setting is one Run or Session of `ezsdr.radio.uhd` over two X300s whose time was set at one PPS edge (UR-7). Two TX bursts are requested at one instant `at`, one per device: in a Spec, two `tx_burst` entries at one `offset_ticks`, which SB-16 resolves to one root instant. For those bursts:
1. **Handed on time.** Each device gets its burst on its own transmit stream, timed at exactly `at`, in whole timed sends through its end of burst (R1, from the per-leaf probe). Each burst plays with no late, refused or underflowed packet, and is acknowledged on its own stream (R1, R2).
2. **Played as when alone.** Device 0's bursts arrive where they arrive when device 0 transmits alone on the same path (R4). Each device plays the same way whether or not the other device plays at the same time (R5).
3. **Ports within the bound.** The two TX ports start less than 100 ticks (500 ns) apart, after the calibration's uncertainty is counted (R3).
4. **The offset is recorded.** The offset is e₁ + T₁ − T₀: the two timekeepers' offset plus the boards' analog difference. It is recorded per topology at 100 MS/s with its uncertainty, over 10 connects per cell. This is an exploratory record, not a bound and not a rate of rare events (§4.6).

**Expected values.** INFERRED by mirroring KL-50 (§4.5):
- distributor: 0 ± 1 tick;
- chain: about +2 ticks, with a connect near −3 or +10 ticks now and then.

A ±1-tick offset does not make the two devices' sample indices identical at 100 MS/s for every grid phase. The claim is in ticks, not "sample-exact".

**Not claimed:**
- **A bound for users.** KL-50 stays "set by the wiring, not checked". The 100-tick bound only attributes a failure.
- **LO phase between the devices.** It is random per tune (UR-9). "Aligned" means time only.
- **Rates other than 1 and 100 MS/s.**
- **Other configurations:** boards other than one UBX-160 v2 and one OBX, more than two devices, other cables or topologies, a loaded host.
- **The Python client's path.** `aligned(at)` passes one `at`, but `repeat` defaults its timestamp in separate calls (`python/ezsdr/session.py:710`). This Spec test leaves the Python path INFERRED.
- **A repeat's later periods and `tx.switch`.**
- **The late path.** A late burst is a FAIL here.
- **Receive alignment.** That is KL-50 and S6.
- **Continuous transmit at 100 MS/s on both devices** (KL-5).
- **A time slip of a second.** UR-7's check of each follower to within 10 ms catches it. No RF window here is meant to locate it.

## 2. Wiring and RF safety

**Devices.**
- Device 0 is #2 (347D541, `addr=192.168.47.37`). Device 1 is #1 (347D545, `addr=192.168.40.36`).
- This is the 8b order (`bench/2026-12-07-n74-8b/results/bundle.jsonl`). #2 is the chain's source.

```
#2 UBX-160 v2 slot A TX/RX ─ a ─[pad A ≥30 dB]─ a' ─► combiner in 1 ┐
#1 OBX        slot A TX/RX ─ b ─[pad B ≥30 dB]─ b' ─► combiner in 2 ┤
                       combiner out ─ c ─[common pad, 20 dB]─► #2 slot A RX2 (device 0) only
#1 RX2 open, #1 slot B empty, no antenna anywhere.
```

**The board move.** With both devices off, move the UBX-160 v2 (32BC76F) from #1 slot B back to #2 slot A.
- On 2026-12-09, #2 has no RF board (`bench/2026-12-08-8c-b/conditions.json`).
- After power-on, a probe must show #1 A = OBX, #1 B empty, and #2 A = UBX.
- Before anything transmits, the test reads both devices' front ends. Unless they show exactly the bound boards, the trial is INCONCLUSIVE and nothing transmits (§5).

**Power budget at RX2.** This is the case of both ports at full power. The test configures much less.
- **Limits:**
  - the UBX's maximum RX input is −15 dBm (VERIFIED in Sol's review, from https://kb.ettus.com/UBX#RF_Specifications; my fetch was refused with HTTP 403);
  - the UBX's maximum TX output is +20 dBm, from the same review;
  - the OBX's maximum TX output is about +20 dBm, INFERRED (`plan/phase8/bench.md:115`). The owner confirms it from the OBX data sheet.

| Term | Worst case: both ports at +20 dBm, coherent |
|---|---|
| Port power | +20 dBm |
| Branch pad | −30 dB |
| Combiner, per path | −3 dB (the ideal 2-way loss; a resistive combiner loses 6 dB, which is safer) |
| Two equal in-phase signals | +6 dB peak over one |
| Common pad | −20 dB |
| **Peak at RX2** | **−27 dBm, 12 dB under −15 dBm** |

- **The rule for other parts:** each branch pad ≥ 30 dB (the bench rule), and branch pad + common pad ≥ 48 dB. That keeps the worst case at least 10 dB under the maximum input. 40 dB branch pads with a 10 dB common pad also meet it.
- **Reverse coupling.** One transmitter reaches the other TX/RX port through two branch pads and the combiner's port-to-port isolation (≥ 6 dB, resistive): +20 − 30 − 6 − 30 ≤ −46 dBm. That is harmless.
- **A terminated branch** (the branch runs and the optional control) puts at most +20 − 30 = −10 dBm into its 50 Ω load.
- **Levels as configured** (TX gain 0 dB, |x| ≤ 0.5, 1 GHz):
  - The 2026-12-07 own loops read −38.7 dB (#2) and −40.3 dB (#1) of full scale at RX gain 0 through 30 dB (`bench/2026-12-07-n74-8b/README.md:26-27`). Through 30 + 3.5 + 20 dB, expect about −62 to −64 dBFS per code: INFERRED, since those loops and this one differ in parts.
  - At 100 MS/s, with the ADC's noise (INFERRED, about −76 dBFS) and 30 dB of processing gain, a peak should stand about 40 dB over the noise-only correlation level.
  - The first reference run prints it. If A's peak stands less than 30 dB over that level, which is 10 dB over P3's absolute threshold, the owner may raise the RX gain for the whole topology before the judged cells, and it is recorded. RX gain does not change the input power at the port.

**Parts and ratings to list for the owner,** recorded with models and serials as `plan/phase8/bench.md:8` asks:
1. **Two branch pads:** ≥ 30 dB, rated for 1 GHz (the bench uses 18 GHz parts), CW input rating ≥ +20 dBm with margin. Common SMA pads are 1–2 W.
2. **One common pad:** 20 dB, or 10 dB with 40 dB branch pads, rated for 1 GHz. Its worst-case input is −7 dBm peak.
3. **A 2-way combiner** covering 1 GHz. Record its type (Wilkinson or resistive), its insertion loss per path and its isolation.
   - The 2026-12-02 splitter, used in reverse, will do once its model is recorded. That run used it in the other direction, with one transmitter, and recorded no model (`bench/2026-12-02-8b0/conditions.json:12`).
4. **Two 50 Ω terminations,** for the branch runs and the optional control.
5. **Cables:** SMA, rated for 18 GHz. The two branches (a + a′ and b + b′) are of one type and length. Record each length and which device drives which branch.
6. **The reference:** the OctoClock-G with 2 × 10 MHz and 2 × PPS 50 cm cables. For the chain, two 50 cm cables, #2 REF/PPS OUT → #1 REF/PPS IN.

**Explicit bindings,** checked by the Module, not left to defaults:
- The selector:
  - `rx: ["0:A:ubx:0"]` and `tx: ["0:A:ubx:0", "1:A:obx:0"]`;
  - `args`, `clock_source` and `time_source` from `two_device_list` (`crates/ezsdr-radio-uhd/tests/hardware.rs:4384-4389`);
  - `link_gbps: [10, 10]`.
- The Spec sets these antennas:
  - `radio.rx.c0.antenna: "RX2"`;
  - `radio.tx.c0.antenna: "TX/RX"`;
  - `radio.tx.c1.antenna: "TX/RX"`.
- RM-31 also refuses a TX/RX receive on #2's board while it transmits (`crates/ezsdr-radio/src/channels.rs:762-797`).
- The RF envelope (RM-19, RM-33; `design/07-radio-model.md:216-221, 356`):
  - a 999–1001 MHz band for each transmit channel;
  - `max_gain_db: 0`;
  - `tx_enabled: [true, true]`, or `[true, false]` in the reference mode;
  - `antenna_ports: ["TX/RX", "RX2"]`.
- **Why `link_gbps` must be written.** The two-device helper builds its profile with `profile` (`tests/common/bundle.rs:204-211`, `tests/common/mod.rs:328`), which declares no `link_gbps`. With the HG image the default is 1 GbE per device (`channels.rs:185-189`), so RM-32 would compare 800 MB/s with 100 MB/s and refuse the 100 MS/s Run (`channels.rs:822-848`, `crates/ezsdr-radio/src/x3xx.rs:446`).
  - `bench_profile`'s default `[10]` has one entry, and two timekeepers need two (`tests/common/mod.rs:286-289`).
  - The owner confirms that both devices stream over their 10 GbE ports.

**What the owner confirms.** Confirm before the first transmitting command, and again after every rewiring:
- each TX/RX port goes first into its own branch pad, and nothing joins a TX/RX port directly to an RX port or to the combiner;
- the combiner's output goes through the common pad to #2 slot A RX2 and nowhere else;
- there is no antenna, #1 slot B is empty and #1 RX2 is open;
- in the branch runs and the control, the free ends named in §3 are terminated.

On 2026-12-07, one confirmation covered the commands that followed on unchanged wiring (`bench/2026-12-07-n74-8b/conditions.json:17`). Whether that holds again is the owner's call. The test checks the rest itself:
- `EZSDR_TX2_ATTENUATOR_CONFIRMED=1` before anything opens;
- TX gain 0 dB, |x| ≤ 0.5, and 1 GHz inside `SAFE_TX_HZ`;
- the envelope;
- the bound boards.

**Quiet before rewiring.** Rewire only after every test process has exited. While a process runs, a device may still emit samples it was handed: up to about 10 ms after the other device is lost (KL-49, `KNOWN_LIMITATIONS.md:60-65`), and the devices stay claimed until the process exits. Until then the pads stay in every TX path.

## 3. Signals, slots, calibration, estimator

**Codes.**
- Two QPSK PN sequences of N = 1 000 samples each, ±0.35 per component (|x| = 0.495):
  - code A is `level_wave` (`tests/common/n74smoke.rs:46`);
  - code B comes from the same generator with a seed chosen so that its cross-correlation with A meets the bounds below.
- The test calls `assert_bench_amplitude` on both codes.
- A pure test asserts both cross-correlation bounds:
  - over relative lags |d| ≤ 8, max |R_AB| is at least 30 dB below the autocorrelation peak (the lags of the both-devices slot);
  - over |d| ≤ M + N, it is at least 20 dB below.

**Cells and slots.**
- Every stream of the Run runs at the cell's rate: 1 GHz, TX gain 0, and `drop_and_flag`, as in `level_cell` (`tests/common/n74smoke.rs:104-122`).
- Slot 0 has both codes, slot 1 has A alone, and slot 2 has B alone. Each stream's first burst is therefore in slot 0.
- Each stream has two bursts: s0 sends A in slots 0 and 1, and s1 sends B in slots 0 and 2.

| Cell | Step (root ticks per sample) | `at` (samples after T0) | Slot starts (samples after `at`) | Search ±M | Quiet Q | Capture |
|---|---|---|---|---|---|---|
| 1 MS/s | 200 | 30 000 | 0, 26 000, 52 000 | 12 000 (12 ms, beyond UR-7's 10 ms) | 2 000 | 79 000 samples from `at` − 14 000 |
| 100 MS/s | 2 | 10 000 | 0, 20 000, 40 000 | 1 500 (15 µs) | 2 000 | 46 000 samples from `at` − 3 500 |

- The search regions of the three slots never overlap: the spacing is greater than 2M + N.
- Bursts on one stream are at least 20× the burst length apart, far beyond UR-22's close gap of 3 samples (`design/18-uhd-radio.md:370`).
- The quiet region is the capture's first Q samples, before any search region.
- **Admission at 100 MS/s:**
  - TX: 2 × 100 MS/s × 4 B = 800 MB/s against 800 MB/s for 10 GbE (`x3xx.rs:446`). RM-32 admits it, since it uses `≤`.
  - RX: 400 MB/s.
  - The next rate on the grid, 200 MS/s, is refused (`x3xx.rs:34-60`).

**Estimator.** Per code c ∈ {A, B} and per slot region, on device 0's capture y:
1. **Correlation.** r_c[k] = Σₙ y[k+n]·conj(c[n]), over lags k within ±M of the slot's expected arrival. The expected arrival is the slot's requested tick plus ref_A in judge mode, and plus 0 in reference mode. k\* = argmax |r_c|.
2. **Located** when both thresholds hold:
   - **absolute:** |r_c[k\*]|² ≥ 100·E_c·P_quiet, that is 20 dB over the noise-only correlation level. E_c = Σ|c|², and P_quiet is the mean |y|² over the quiet region. Noise alone exceeds this anywhere in the region with negligible probability.
   - **cross-code:** |r_c[k\*]|² ≥ 10·X_c, that is 10 dB, where X_c is the largest |r_c|² over the region of the *other* code's alone slot.
     - X_c is what the other code puts into c's correlator, measured in this trial through both analog paths and at both gains.
     - In slot 0, the other code is at about the same relative lags, so the cross term there is at most about X_c. A code that is absent therefore stays unlocated even when the other code is strong.
3. **Unambiguous** when the largest |r_c[k]| with |k − k\*| > 2 is at least 6 dB below the peak. This excludes the main lobe and device 0's internal leak.
4. **Refinement.** Interpolate the complex r_c around k\* by windowed sinc (±8 samples). Maximise its magnitude over δ ∈ [−½, ½] on a 1/64-sample grid: k̂ = k\* + δ.
   - A pure test puts the code through a symmetric band-limited channel (cut-off 0.4 of the rate) at fractional delays of 0, ⅛, …, ⅞ sample, with the other code at −10 dB at another delay. It asserts |k̂ − τ| ≤ 0.05 sample.
   - That bound is U_est = 0.05·step per code, and 0.1·step for a difference: 20 ticks at 1 MS/s and 0.2 tick at 100 MS/s.
   - That the real DUC, DDC and analog response behaves as the model does is INFERRED.
5. **Results:**
   - arrival = the capture's first root tick (`first_block_root_ticks`, `tests/common/bundle.rs:261`) + k̂·step;
   - loop_c,s = arrival − the slot's requested tick;
   - Δ₀ = arrival_B,0 − arrival_A,0 (both devices, slot 0);
   - Δ_alone = loop_B,2 − loop_A,1;
   - Δ_ports = Δ₀ − branch.

**What Δ is.** Let:
- e₁ = how far device 1's timekeeper lags device 0's;
- Tᵢ = device i's TX pipeline plus analog delay;
- cᵢ = the delay from device i's TX/RX port to the combiner's common port;
- R₀ = device 0's receive delay.

Then **Δ = e₁ + (T₁ − T₀) + (c₁ − c₀)**. R₀, cable c and the common pad cancel exactly. e₁ and T₁ − T₀ are not separated: the user gets their sum at the ports.

**Calibration, per topology.**
1. **Reference runs: code A on the actual path.**
   - The reference mode is the same two-device Bundle and the same open. Only stream s0 sends: code A in slots 0 and 1. Device 1's transmit channel is in no stream, so it radiates nothing.
   - Run 5 trials per rate. ref_A is the median of the 10 loops, and h_A is half their range.
   - Device 0's TX and RX share one clock, so ref_A does not depend on e₁. Same-connect calibration is not needed for A.
   - At 1 MS/s, ref_A is expected near the 44-sample own loop of 2026-12-07 (`bench/2026-12-07-n74-8b/results/n74.jsonl:5`). It is the same UBX, TX and RX, plus a few ns of combiner and cable. This is a cross-check, recorded, not a reference.
2. **Code B in the same connect.** Code B's arrival includes e₁, which changes per connect, so B is calibrated only within the trial: its slot 2.
3. **Branch difference c₁ − c₀,** measured independently on one clock. Once, in the distributor topology, at 100 MS/s:
   - After the processes have exited, move cable b's device end from #1 TX/RX to #2 TX/RX. Terminate cable a's free end. The owner confirms.
   - Run the reference mode 5 times. branch = the median of these loops − the median of the 100 MS/s reference loops.
   - Restore the wiring. The owner confirms.
   - Device 0's TX, its internal leak and cable c are common to both sets, so they cancel.
   - U_branch = the two sets' half-ranges + 2·U_est at 100 MS/s, at least 0.5 tick.
   - This replaces rev 1's swap. The swap compared fresh connects and confounded a change in e₁ with c₁ − c₀.
4. **Leak.**
   - Device 0's own TX reaches its RX2 inside the board, 1–2 ticks before the external copy. That biases code A only, so it enters Δ. INFERRED: at least 16 dB down if the board's isolation is ≥ 50 dB, which gives U_leak = 0.3 tick.
   - The optional control measures it. Terminate combiner input 1 and the end of cable a′. The owner confirms. Run the reference mode 3 times at 100 MS/s. Then U_leak = (leak amplitude / external amplitude) × max(|offset|, 2 ticks). Restore the wiring; the owner confirms.
5. **Into the judged run.** U_cal = U_branch + U_leak, computed by the orchestrator from the TX2REF lines and passed with ref_A, h_A and branch (§5).

## 4. Verdict

### 4.1 FAIL rules (each judged per trial; the rehearsal books every boundary on both sides, §5)

- **R0 Admission.**
  - The Run (two TX streams and one RX stream at the cell's rate, `link_gbps: [10, 10]`) must be admitted and started.
  - Any refusal at assembly, validate or start is a FAIL with its reason: RM-32, RM-19/RM-33, RM-31, UR-21 or another.
  - The one exception is §4.2's board mismatch, which is found before the profile is built.
- **R1 Handed on time, per leaf, from each `ProbeDevice`'s `tx_send` rows** (`tests/common/probe_device.rs:674-715`: stream, `at`, `sob`/`eob`, class, sample counts, accepted count). For every scheduled burst b on stream s with requested tick r_b = T0 + offset_b·step:
  - **Addressed.** b's sends are on stream s and on the leaf whose `tx_open` opened s with b's transmit channel: leaf 0 opens s0 on its local channel 0, and leaf 1 opens s1 on its local channel 0. A payload send on another stream or leaf is a FAIL ("misaddressed").
  - **Timed.** The first send of class `start` for b has `at == r_b`. Each later payload send of b is timed at the end of the one before it. On s, no payload-bearing send is untimed: the only untimed send UR-22 allows is the four-zero `flush` (`design/18-uhd-radio.md:370`). An untimed or mistimed payload is a FAIL whatever the RF shows.
    - The DUC carries a burst's first timestamp and clears time on untimed input, so an untimed payload plays on arrival (H5).
  - **Whole.** Every send is accepted whole: `accepted_samples` equals its sample count. The sends tile [r_b, end) without a gap. The EOB send ends at r_b + N·step to r_b + (N + 2)·step, the most UR-22's close may pad. The device bursts on s are exactly the scheduled ones.
  - **Acknowledged.** b has its own `BurstAck`: on stream s, not a flush's (`acks_in` with the stream as a parameter, `tests/common/n74smoke.rs:56-70`).
    - At 1 MS/s, the ack lies in [end − 200, end + 2 000] root ticks, where end = r_b + N·step. That window comes from timed bursts acked at end + 1 tick at 1 and 2 MS/s (`plan/phase8/bench-results.md:331`).
    - At 100 MS/s, the window is outside the conditions it was measured under (AGENTS §9). Only presence is judged there, and ack − end is recorded.
  - The probe must hold a complete record (`rows_complete`). At 100 MS/s, leaf 0's receive rows would overrun `PROBE_ROW_LIMIT`: 65 536 rows, one per receive block (`probe_device.rs:10, 649`). So the helper sets a new test-only probe switch that keeps `tx_send` rows and drops `rx_recv` rows.
- **R2 Nothing went wrong on a tested stream.** Any of these is a FAIL naming it and its stream:
  - `TIME_ERROR`, `TX_UNDERFLOW`, `LATE_COMMAND` or `COMMAND_REJECTED`;
  - a refused stage or action of the trial's transmit or capture;
  - a device fault (`run_faults`, `tests/common/iii.rs:33`).
- **Location.**
  - A code located in one of its scheduled slots and not in the other is a FAIL ("burst <c> slot <s> not at its instant").
  - At 100 MS/s, a code located in none of its slots is a FAIL ("not located within ±M; a time error beyond M or a broken path"). It belongs to that trial: another open cannot locate it (Sol, minor), and the 1 MS/s cell before it has shown the RF path working.
  - At 1 MS/s, see §4.2.
- **R3 Port offset within 100 ticks, after the uncertainty.**
  - U = U_est,Δ + U_cal + |Δ₀ − Δ_alone|. The last term is measured: it covers both cross-code interference and any difference between first and second bursts.
  - FAIL if |Δ_ports| − U ≥ 100 ticks. PASS needs |Δ_ports| + U < 100. Anything between is INCONCLUSIVE (§4.2).
  - Why 100 ticks:
    - it is half a sample at 1 MS/s, so a whole-sample error (200 ticks) FAILs even with the 1 MS/s U, at most about 61 ticks;
    - it is 10× the largest RF-observed timekeeper offset, KL-50's 10 ticks.
  - It is not a user bound. Rev 1 also cited the 20-tick PPS-increment excursions as support. That is a different observable from RF skew, and the support is dropped.
  - In Sol's sequence, a true +101 ticks with a −2-tick bias reads +99. That no longer passes when U ≥ 1.
- **R4 Device 0 plays as it does alone on the same path.**
  - For both A slots: |loop_A − ref_A| < step/2 + h_A + U_est. That is 110 + h_A ticks at 1 MS/s and 1.1 + h_A at 100 MS/s. Otherwise FAIL.
  - It catches device-side mistiming that the probe cannot see: a timestamp cleared in the FPGA, or a first-burst shift. It cannot see a delay that is constant in the reference runs and the trial alike; that delay is part of T₀.
  - Device 1's absolute timing follows from R4 and R3 together, and its ack.
  - R4 is mandatory: judge mode refuses to start without the calibration.
- **R5 Each device plays the same with and without the other.**
  - |loop_A,0 − loop_A,1| and |loop_B,0 − loop_B,2| must each be ≤ 20 ticks at 1 MS/s (0.1 sample) and ≤ 1 tick at 100 MS/s (half a sample). Otherwise FAIL.
  - These tolerances are far above the estimator's error and below one sample, so an off-by-one first burst FAILs.

### 4.2 INCONCLUSIVE (the trial cannot judge alignment; never a PASS)

- **The connect failed for a reason other than a judged UR-7 failure:**
  - a reference lock failure (KL-1; its "about 8 % at N = 2" is an independence estimate);
  - identification;
  - an open;
  - devices whose front ends are not the bound boards. This is found before any transmit.

  A judged UR-7 failure is a FAIL with the procedure's reason, as in the bundle test.
- **The Run ended other than by the client's stop:** a loss or an unlocked reference.
- **The capture** has a gap (`GAP_BEFORE`, an overflow) or does not start at its requested index.
- **The probe's record is incomplete.**
- **At 1 MS/s, a code located in none of its slots** ("no RF path for <c>"). The ±12 ms search covers UR-7's whole 10 ms bound. With R1 clean, which includes an ack inside its window on the device's own clock, an absence there is the path, the LO or the level.
- **A located code is ambiguous** (P3's 6 dB second-peak rule).
- **The uncertainty straddles the bound:** 100 − U ≤ |Δ_ports| < 100 + U.

### 4.3 Precedence

1. **FAIL wins.** If any §4.1 rule fires, the trial is FAIL, whatever else happened, including a loss or unlock that ended the Run. The verdict line lists every FAIL reason.
   - A tested refusal (R0, R2's `COMMAND_REJECTED` or a refused stage) is therefore never retried away.
   - A FAIL that a loss caused is still FAIL. The README may attribute it afterwards.
2. **Then INCONCLUSIVE,** only when no FAIL rule fired.
3. **Otherwise PASS.**

### 4.4 Measurements and conditions (recorded; no PASS bound)

**Per trial:**
- Δ₀, Δ_alone, Δ_ports and U with its three terms;
- all four loops;
- each burst's ack − end;
- each code's peak level, P_quiet, X_c and the second peak;
- R1's send summary per leaf;
- the time check's `time_delta_ticks` per device. It is recorded but is not evidence of alignment: 0 can mean the follower's read fell inside the host bracket (`crates/ezsdr-radio-uhd/src/set_time.rs:142`).

**Per topology:**
- ref_A and h_A per rate;
- branch and U_branch;
- U_leak, and whether it was measured.

**Conditions,** in `bench/<date>-tx2/conditions.json`:
- the commit, boards and slots, FPGA 39.3, UHD 4.10;
- the pads, the combiner and the terminations, with models and ratings;
- the cables per branch and which device drives which;
- the confirmations with times;
- the reference topology and its cables;
- 1 GHz, the gains, amplitude 0.495, N, and the cell and slot table;
- the host load;
- both links at 10 GbE.

### 4.5 Reconciliation with KL-50

- **What KL-50 measured.** S6 used raw UHD at 200 MS/s, with one source split to both devices. `lag > 0` means device 1's copy is later in its capture (`plan/phase8/tools/sync_check/README.md:33`).
  - Distributor: 0 in 10 of 10 connects.
  - Chain: −2 in 8, +3 in 1 and −10 in 1 (`bench/2026-12-02-8b0/results/sync_check.jsonl:18-37`). The +3 run read `ref_locked=0,1`.
- **The mirror.** A timekeeper that lags by e₁ starts its capture e₁ later, so lag ≈ −e₁. It starts its transmit e₁ later, so Δ ≈ +e₁.
- **Prediction (INFERRED):** Δ_ports ≈ −lag, compared by distribution; these are different connects and different sessions.
- **Comparing.** A distributor median that differs from 0 by more than 2 ticks plus U is a finding for the orchestrator, not a FAIL. T₁ − T₀, which is the OBX against the UBX, is the likely cause.
- **What this design does not decide:**
  - whether KL-50 gains a transmit sentence;
  - KL-6's "PPS-aligned starts" wording, which predates the D2 results;
  - any bound for KL-50.

  These are the owner's, after the session. A bound would need AGENTS §9's sweep.

### 4.6 Trials, cells, and what ten opens support

- **One trial per invocation:** a fresh process, open and time setting. KL-50's offset changes between connects, and a second open in one process is only INFERRED to behave like a new process.
- **A cell passes** with 10 PASS trials and no FAIL. INCONCLUSIVE trials are rerun, up to 5 extra; beyond that the cell is INCONCLUSIVE. A FAIL ends the cell; it is not rerun away.
- **Cells,** in this order, so that the 1 MS/s cell shows the RF path before its 100 MS/s cell:
  1. distributor 1 MS/s;
  2. distributor 100 MS/s;
  3. chain 1 MS/s;
  4. chain 100 MS/s.

  That makes 40 judged trials. Calibration adds 5 reference trials per rate and topology (20 in all), 5 branch trials, and 3 for the optional control.
- **The limit of the claim.** Ten opens per cell are an exploratory record. They show each topology's usual offset, not a ceiling for the wiring, and they make no claim about rare events.
  - With 0 outliers in 10, the 95 % upper bound on the outlier rate is still about 26 %.
  - KL-50's chain had 2 non-modal results in 10.

## 5. The hardware tests and their rehearsal

**Tests,** in `crates/ezsdr-radio-uhd/tests/hardware.rs`, each `#[ignore = "needs a USRP: see plan/phase7/bench.md"]`, next to `hw_bundle_receive_two_devices`:
- `hw_bundle_aligned_transmit_two_devices`: judge mode, three slots;
- `hw_bundle_transmit_reference_loop`: reference mode, code A alone.

Both are thin calls into a new `tests/common/bundle_tx.rs`.

**Environment:**
- `EZSDR_UHD_ARGS`, `EZSDR_UHD_ARGS1` and `EZSDR_UHD_TOPOLOGY`, as today.
- `EZSDR_TX2_ATTENUATOR_CONFIRMED=1`, asserted before anything opens.
- `EZSDR_TX2_RATE`: `1e6` (the default) or `100e6`. Anything else is refused.
- `EZSDR_TX2_RX_GAIN_DB`: 0 by default.
- Judge mode also needs these, in root ticks, for this topology and rate; it refuses to start without them:
  - `EZSDR_TX2_REF_A`;
  - `EZSDR_TX2_REF_SPREAD` (h_A);
  - `EZSDR_TX2_BRANCH`;
  - `EZSDR_TX2_U_CAL`.

**Output lines:**

```
TX2REF <topology> rate=<r> serials=<s0>,<s1> t0=<tick> loops=<l0>,<l1> peak_db=<…> level_db=<…> quiet_db=<…> acks=<…> ack_minus_end=<…> sends=<…> faults=<…> ended=<…>
VERDICT tx2ref PASS | FAIL <reasons> | INCONCLUSIVE <reasons>
TX2 <topology> rate=<r> serials=<s0>,<s1> t0=<tick> at=<tick> step=<s> n=1000 loops=A:<l0>,<l1> B:<l0>,<l2> delta0=<Δ₀> delta_alone=<…> delta_ports=<…> u=<U>(est=<…>,cal=<…>,cross=<…>) peak_db=<…> cross_db=<…> second_db=<…> quiet_db=<…> acks=<…> ack_minus_end=<…> sends=<…> faults=<…> time_check=<…> ended=<…>
VERDICT tx2 PASS | VERDICT tx2 FAIL <reasons> | VERDICT tx2 INCONCLUSIVE <reasons>
```

- The reference mode judges R0–R2, A's location and R5 for code A. Its PASS means its loops can be used as a reference.
- Both tests fail unless the verdict is PASS.

**Path:** `common/bundle.rs`'s sequence, factored out of `bundle::attempt` into one shared function:
1. identify;
2. open, and check the serial;
3. wrap each device in a `ProbeDevice`;
4. `Bundle::new`;
5. read the front ends; anything other than the bound boards is INCONCLUSIVE, with no transmit;
6. build the profile: §2's selector and envelope, with `link_gbps: [10, 10]`;
7. `try_assembly_on`;
8. `Run::start_spec`.

**Spec:**
- receive c0 → s0, on device 0;
- transmit c0 → s0 (device 0) and c1 → s1 (device 1); the reference mode binds s0 only;
- the explicit antennas;
- four `tx_burst` entries per §3's slot table (two in the reference mode), `repeat: false`, `drop_and_flag`;
- the capture's `update_parameter sink.capture_samples` at the window's start.

**Reuse:**
- `level_wave`;
- `acks_in`, with the stream as a parameter;
- `run_faults`;
- `capture_of` and `read_capture` (`tests/common/mod.rs:788-792`);
- `first_block_root_ticks`;
- the complex `correlation` behind `correlate` (`tests/common/mod.rs:944`).

**New code, all test-side:**
- the slot estimator and the windowed-sinc refinement;
- a `Reading` with a pure `judge`, as `bundle::judge` has;
- three `ProbeDevice` switches:
  - keep `tx_send` rows and drop `rx_recv` rows (used on hardware);
  - a combiner hook on leaf 0's `rx_recv` (rehearsal only);
  - rewrite the `at` of a leaf's payload sends, shifting or dropping it (rehearsal only).

Nothing in `src/` changes.

**Rehearsal** (default suite, `crates/ezsdr-radio-uhd/tests/fake.rs` beside the bundle rehearsals, through `bundle_run`'s `wrap` and `after_build` seams):
- **The combiner model.** The hook replaces device 0's received samples with y(t) = g_A·tx₀(t − L_A) + g_B·tx₁(t − L_B) + n(t).
  - tx₀ and tx₁ are what each `FakeDevice` accepted and emitted: `FakeDevice::transmitted_on` (`crates/ezsdr-radio-uhd/src/device.rs:1423`). It holds only samples inside the radio's accepted interval (`device.rs:2488-2503`), so a dropped late packet or an abandoned burst is absent, as on hardware.
  - n is seeded noise at a set level.
  - The fake's own receive model (a loopback on the same channel, else a ramp, `device.rs:1629-1650`) is not used.
  - **The baseline is explicit.** Each rehearsal sets L_A, L_B, g_A, g_B and the noise, and gives the judge matching calibration: ref_A = L_A, h_A = 0, branch = 0, and a stated U_cal.
  - Delays are whole samples. Fractional delays belong to the estimator's pure test.
- **Rehearsals:**
  1. **Admission (R0):** with `link_gbps: [10, 10]`, two 100 MS/s transmit streams are admitted and the trial runs. At 200 MS/s, the next rate on the grid, RM-32 refuses and the verdict is FAIL naming R0. The cell function takes the rate directly; only the environment parser refuses 200e6.
  2. **R3 at 100 MS/s, with U_cal = 3.8, so U = 4 ticks:** a B offset of 47 samples (94 ticks) is PASS; 48 (96) and 51 (102) are INCONCLUSIVE; 52 (104) is FAIL. Healthy runs print Δ equal to the injection. At 1 MS/s: 0 is PASS and 1 sample (200 ticks) is FAIL.
  3. **R4:** L_A = ref_A is PASS; ref_A ± 1 sample is FAIL, at both rates.
  4. **R5:** B's delay differs by one sample between slot 0 and slot 2 at 100 MS/s: FAIL. Equal delays: PASS.
  5. **A-only** (g_B = 0): B is not located. FAIL at 100 MS/s; INCONCLUSIVE "no RF path" at 1 MS/s.
  6. **B-only** (g_A = 0): the same for A, and R4 is not judged.
  7. **B located in slot 0 but not in slot 2:** FAIL by the location rule.
  8. **Mistimed payload:** every payload send on leaf 1 has its `at` moved 2 samples later, and the combiner moves L_B back 2 samples, so that every RF rule (R3–R5, location) passes. The verdict is FAIL naming R1 alone. This is the "regardless of the RF lag" case.
  9. **Untimed payload:** leaf 1's first `start` send loses its `at`. FAIL naming R1.
  10. **Ack:** device 1's burst ack is suppressed (`FakeFault::DropAckOfSend`), while its open flush's ack and stream 0's two acks are present. FAIL naming R1 for s1, so neither the flush's ack nor another stream's counts.
  11. **Late:** device 1's send delayed past its lead. FAIL under R2, naming the stream.
  12. **One receive block lost** in the window: INCONCLUSIVE.
  13. **Device 1 with `NoPps`:** FAIL with UR-7's reason.
- **Pure tests:**
  - `judge` at every edge of R0–R5, the location rules, P3 and the uncertainty band, including fractional values;
  - the precedence: a FAIL with a loss end is FAIL; a loss alone is INCONCLUSIVE; a refusal is FAIL;
  - R1's span: an end of N·step and of (N + 2)·step is accepted; (N + 3)·step, a gap, or an overlap is not;
  - the 1 MS/s ack window at end − 200 and end − 201, and at end + 2 000 and end + 2 001;
  - the estimator's fractional-delay case (§3);
  - the codes' cross-correlation bounds.
- **Mutation rows,** written by the implementer with AGENTS §7's anchors:
  - each FAIL rule and its comparison;
  - the three P3 thresholds;
  - the uncertainty's sign in R3;
  - the precedence order;
  - the per-stream, non-flush ack filter;
  - R1's `at` equality and its untimed test;
  - the interpolation's sign.
- **The first Run that transmits on two devices.**
  - Today no Run on the fake does: `grep -n 'fn two_devices_' crates/ezsdr-radio-uhd/tests/fake.rs` lists nine tests, none with a transmit stream.
  - The follower's transmit is tested only at the provider level (`src/provider/mod.rs:3178`).
  - A device with transmit only, no receive, is INFERRED to be accepted in a Bundle.
  - If the rehearsal exposes a Module defect, the fix is production code, and the step becomes a risky one (AGENTS §9 step 1).

**Bench command,** in handoff §6.3's form. Each cell loops 10 times, with one log each. The reference mode runs `hw_bundle_transmit_reference_loop` without the four calibration variables.

```
docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
  -v "$PWD:/work" -v "$HOME/ezsdr-bench:/bench" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
  -e EZSDR_UHD_ARGS=addr=192.168.47.37 -e EZSDR_UHD_ARGS1=addr=192.168.40.36 \
  -e EZSDR_UHD_TOPOLOGY=distributor -e EZSDR_TX2_RATE=100e6 \
  -e EZSDR_TX2_REF_A=<ticks> -e EZSDR_TX2_REF_SPREAD=<ticks> -e EZSDR_TX2_BRANCH=<ticks> -e EZSDR_TX2_U_CAL=<ticks> \
  -e EZSDR_TX2_ATTENUATOR_CONFIRMED=1 ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware hw_bundle_aligned_transmit_two_devices -- --ignored --nocapture
```

## 6. Hardware facts each step relies on

| # | Fact | Status and source |
|---|---|---|
| H1 | A payload with a time spec is delivered timed. The radio releases a timed burst when its time equals the timestamp, and drops a late one with `ERR_TX_LATE_DATA` | VERIFIED: UHD 4.10 `host/include/uhd/types/metadata.hpp` L157-178; `fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_tx_core.v` L337-380 (copy in `/tmp/uhd410-src`) |
| H2 | The X300 radio runs one sample per clock (NSPC = 1) | VERIFIED: `host/include/uhd/rfnoc/blocks/radio.yml` L11-18 (Sol) |
| H3 | The `BurstAck` is made at digital EOB with a radio-time stamp. Timed bursts were acked at end + 1 tick | Source VERIFIED (H1's file). Bench at 1 and 2 MS/s VERIFIED (`plan/phase8/bench-results.md:331`). At 100 MS/s INFERRED |
| H4 | A late timed burst is dropped whole: nothing radiates and there is no ack | VERIFIED at 1 MS/s on #1, and at 1 and 10 MS/s on both boards with the Module's chunking (`bench-results.md:459, 475`). At 100 MS/s INFERRED |
| H5 | The DUC carries a burst's first timestamp and clears time on untimed input, so an untimed payload plays on arrival | VERIFIED: `fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_duc/rfnoc_block_duc.v` L304-343; `fpga/usrp3/lib/rfnoc/axi_rate_change.v` L396-440 (Sol) |
| H6 | `set_time_next_pps` writes the time and arms the latch for the next PPS edge | VERIFIED: `host/lib/usrp/x300/x300_mb_controller.cpp` L121-128 (copy in `/tmp/uhd8b4`) |
| H7 | UR-7 arms 0 at one edge and checks each latch and each follower to within 10 ms. It does not see less (UR-7e). `time_delta_ticks=0` may only mean the read fell inside the host bracket. Dec 7's `first_block == T0` is receive-only evidence | VERIFIED: `design/18-uhd-radio.md:235-256`, `src/set_time.rs:142`. Bench: 10 of 10 per topology (`bench/2026-12-02-8b3/README.md`; `bench/2026-12-07-n74-8b/README.md:12, 14`) |
| H8 | The Bundle routes a stream's calls to the leaf it was opened on, and passes `at` unchanged. Transmit streams have separate owners | VERIFIED: `src/bundle.rs:291-315, 446-449`; `src/provider/mod.rs:863` |
| H9 | Both Spec entries resolve to one root instant | VERIFIED: SB-16 (`design/03-spec-and-binding.md:189`). The Python path is INFERRED (`python/ezsdr/session.py:710`) |
| H10 | S6 receive lags: distributor 0 (10 of 10); chain −2 (8), +3 (1, `ref_locked=0,1`), −10 (1) | VERIFIED: `bench/2026-12-02-8b0/results/sync_check.jsonl:18-37`. Its mirror into transmit is INFERRED |
| H11 | Each board's own loop at 1 MS/s is 44 samples, 40 of 40. This bounds UBX TX + RX and OBX TX + RX, not the cross path | VERIFIED: `bench/2026-12-07-n74-8b/results/n74.jsonl`. Used only to cross-check ref_A |
| H12 | Equal DUC and DDC latency on both devices at one rate | INFERRED: the same FPGA 39.3 |
| H13 | With `link_gbps: [10, 10]`, two 100 MS/s transmit streams are admitted, and 200 MS/s is refused. The HG default of 1 GbE refuses 100 MS/s | VERIFIED: `crates/ezsdr-radio/src/channels.rs:185-189, 822-848`, `x3xx.rs:446` |
| H14 | A 100 MS/s capture is clean in this cell | INFERRED. On Dec 7, captures lost data at 100 MS/s under churn and at 200 MS/s (`bench/2026-12-07-n74-8b/README.md:19`); such a trial is INCONCLUSIVE |
| H15 | LO phase is random per tune, and a constant phase cancels in \|r\|. The residual frequency offset is negligible | Phase: VERIFIED (UR-9, `design/18-uhd-radio.md:270`). Frequency: INFERRED |
| H16 | The board's internal TX-to-RX2 isolation is at least 50 dB, which gives U_leak = 0.3 tick | INFERRED; the optional control measures it |
| H17 | The Module reads no LO lock | VERIFIED: `grep -rn lo_locked crates/ezsdr-radio-uhd/src design/18-uhd-radio.md` finds nothing |
| H18 | A second open in one process locks as a new process would | INFERRED (KL-1); avoided by one trial per process |
| H19 | UBX: maximum RX input −15 dBm, maximum TX +20 dBm. OBX: maximum TX about +20 dBm | UBX: VERIFIED by Sol (kb.ettus.com/UBX; my fetch got HTTP 403). OBX: INFERRED (`plan/phase8/bench.md:115`); the owner confirms |
| H20 | Windowed-sinc refinement is within 0.05 sample on a symmetric band-limited channel; parabolic refinement is biased | The model: pure test, to be written. The real DUC, DDC and analog response: INFERRED. The parabola's bias: https://pubmed.ncbi.nlm.nih.gov/18238424/ |

**What could make a trial fail for reasons other than misalignment:**
- **A reference lock failure at connect** (KL-1): INCONCLUSIVE; rerun.
- **A reseated UBX with no LO lock:** code A is not located. INCONCLUSIVE at 1 MS/s, and the reference runs show it first.
- **A board in the wrong slot:** INCONCLUSIVE before any transmit.
- **Host lateness under load:** R2 FAIL. Record the load. A FAIL stays a FAIL; the README attributes it.
- **A capture gap at 100 MS/s** (load, or a NIC back at MTU 1500): INCONCLUSIVE. Run `bench-host.sh --apply` first.
- **A path that breaks between the 1 MS/s and the 100 MS/s cell:** FAIL "not located" at 100 MS/s. Check the wiring, then rerun the cell; the FAIL is recorded.
- **An unmeasured branch difference:** removed by the branch runs.
- **The leak:** covered by U_leak.
- **A chain outlier** (−10 ticks): recorded, and it passes R3.
- **A 10 MHz miswire:** it drifts and FAILs, at 100 MS/s as "not located" if the drift exceeds 15 µs.
- **A second process opening a held device** (KL-56): nothing else touches the devices during a trial.
- **A probe record overflow:** INCONCLUSIVE, unless the rx-row switch is on.

## 7. Rough bench time (estimates)

| Step | Minutes |
|---|---|
| Board move (UBX: #1 slot B → #2 slot A), power-on, probe both devices | 15 |
| RF wiring with the pads; record parts, ratings and lengths; owner confirms; both 10 GbE links confirmed | 15 |
| Reference: distributor | 5 |
| Reference runs, A alone: 5 at 1 MS/s and 5 at 100 MS/s (≈ 35 s per trial: two opens, follower lock, PPS edge, 2 s lead) | 6 |
| Branch runs: processes exited; rewire device 0 to branch B; owner confirms; 5 at 100 MS/s; restore; owner confirms | 15 |
| Optional leak control: terminate branch A; owner confirms; 3 at 100 MS/s; restore; owner confirms | 8 |
| Distributor 1 MS/s: 10 trials plus reruns | 7 |
| Distributor 100 MS/s | 7 |
| Reference: chain | 5 |
| Chain reference runs, 5 per rate | 6 |
| Chain 1 MS/s | 7 |
| Chain 100 MS/s | 7 |
| **Total** | **about 95, plus 8 for the control; about 2 h with slack** |

**Not counted:**
- implementing and reviewing the tests;
- the release build in the container (about 5 min);
- moving the UBX back for 8c (about 10 min).

**Order on the day:** TX2 last, after the 8c-2a items and B10. The board move takes the UBX out of #1 slot B.

**Owner decisions this design needs:**
1. The board move, and TX2's place on the bench day.
2. The pads: 30 dB branch pads with a 20 dB common pad, or 40 dB with 10 dB. Also confirm the parts' ratings, the OBX's maximum TX power, and both 10 GbE links.
3. Whether one attenuator confirmation covers a block of commands on unchanged wiring.
4. Whether to run the optional leak control. Without it, U_leak is the INFERRED 0.3 tick.
5. Whether to raise the RX gain after the first reference run, if the level is low.
6. After the session: the KL-50 and KL-6 wording.
