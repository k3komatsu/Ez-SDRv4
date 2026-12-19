# Narrow Re-check Review — Simulation Impairments & User Models (`36-sim-impairments.md` v4)

- **Reviewer:** Gemini Neon (high effort) — read-only narrow re-check (`AGENTS.md` §9 step 0); no build/test run.
- **Target:** `/tmp/simimp-neon2/review/design.md` (v4), `36-dispositions.md`, v1 reviews (`36-review-fable.md`, `36-review-astra.md`, `36-review-neon.md`), codebase at `main` `bc45ac3c`.
- **Verdict:** **FAIL** — 2 Blocking, 3 Major, 3 Minor. C2's core architecture (opaque `Rf`/`Air`, `W` retention, `horizon` min, `key`/`draw`, no Kernel changes) is sound and all owner decisions stand, but two concrete contract breaks between C2, S2, and S4 (one breaking `Medium::field` after the v4.0 freeze and violating CH-9/MA-30; one dropping LO leakage/EOB tails in S2) must be fixed in v4 before implementation.

---

## 1. Concrete Failure Scenarios (Derived First)

1. **S4 × S2 CH-9 violation & post-freeze `field` break (VERIFIED arithmetic):** TX A (`1 MS/s`, `D_tx = 45`, `eps_A = +1000 ppm`, `o_A = 0`) → RX B (`100 MS/s`, `D_rx = 0`, `tau_p = 0`, `eps_B = 0`). At round `V = 1_000_000_000 ns`, `d_A(V) = n_A(V) = 1_001_000_000 ns` (TX sample `j = 1_001_000`, cut by a `Stop` at `V`). Its antenna time in true time is `(1_001_000_000 + 45_000)/1.001 = 1_000_044_955 ns`. If S2 computes lookahead from nominal `D_tx·T_tx = 45_000 ns`, RX B at `a = V − 10 ns` reads `t_k = V + 44_990 ns > 1_000_044_955 ns`, mapping to `j = 1_001_000` — present if RX steps first, cut if TX steps first (CH-9/MA-30 failure). Separately, §18 puts S4 after the v4.0 freeze, yet §12.2 #25 changes `Medium::field`'s signature in S4.
2. **S2 × C2 silent drop of LO leakage & EOB tails + wrong `Δf = 0` bypass (VERIFIED):** `lab.iq_mixer` (§8.8) has `lo` on TX c0 (continuous `repeat`) and `iq` on TX c1 (coupling `tx1 → rx0`). Before `iq`'s first burst, `ChannelModel.clock` is `None` (`crates/ezsdr-mock-radio/src/channel.rs:95,107`), and in gaps or EOB tails `iq` has no active segment. If S2's CH-8 window mouth iterates only active segments of `port`, `radiate` is never called and LO leakage + EOB FIR tails vanish in S2. Meanwhile, §6.2's path-level `Δf = 0` bypass skips the kernel on equal-rate on-grid paths even though `lab.iq_mixer` emits `Δf ≠ 0` LO leakage and image tones on the same port.
3. **Silent `NaN` / error leak inside `field` & `lab.iq_mixer` (VERIFIED):** (a) `receive` calls `air.hear(f64::NAN, 0)`: without an explicit `f.is_finite()` check, `|f_s − f| < bw` evaluates `false` and returns `Iq::ZERO` instead of stopping with MR-45. (b) `lab.iq_mixer` calls `lo.value.unit()` on a zero LO sample: `0/0 = NaN` crashes the Run. (c) Two receivers `rx_a`, `rx_b` both hit a failing `tx` FrontEnd in round `V`: `crates/ezsdr-kernel/src/coordinator/stepping.rs:17-24,193-203` records faults in stepping order and `KC-32` keeps the first end, so `termination.reason`'s `KC-30: <fragment>` depends on stepping order, contradicting §8.7's "step の順に依らない".
4. **S2 × C2 cost blowup (INFERRED):** With `W = 64` and S2's 32-tap window (up to 90 taps at `M ≥ 3`), calling `lab.iq_mixer::radiate` per window sample without reuse executes ~2,100 `TxPlan` mutex locks + `powf`/`sin_cos` + 32 `Vec` heap allocations per RX sample (~100–200 s wall time per 1 s at 1 MS/s, 10–30× worse than §11's ~10 µs ZOH estimate).

---

## 2. Check of §8 C2, v1 Blockers, Specs/KL/Freeze, and Scope

- **§8 C2 verification (VERIFIED against `S/channel.rs`, `M/channel.rs`, `M/lib.rs`):**
  - *CH-9 & MA-30:* Under ZOH (C), `rf.tx(c, k)` (`k ≥ 0`) reads `j = ⌊(at − origin)/ratio⌋ − D_c − k` at `at < V`, and `hear(f, k)` reads `a − k·ratio < V`: all finalized, stepping-order independent (except `KC-30` fragment name on multi-RX error: M1). Breaks only under S2 × S4 (B1).
  - *CH-12 retention:* `horizon` taking min of all paths from all ports of `X` AND `X`'s own RX floor keeps an uncoupled LO channel alive while either any port is heard or `X` receives (`S/channel.rs:340-355`, `M/lib.rs:2725-2753`). Before TX-only `X` steps once, `floors[X]` is `Unknown` (safe); after step 1, `read_floor(&[], …)` releases `Never` (`min(paths, Never) = paths`). Subtracting `W` in `TxPlan::retire`/`fold` (`M/channel.rs:125,147`) and adding `W` in `read_floor` (`M/lib.rs:2752`) preserves repeats, MR-42 switches (`admit` caps replaced repeat at `start`, kept until `horizon − delay − W ≥ start`), gaps, and EOB tails; RM-41 `tx_booked_bytes` is unaffected (`M/lib.rs:2868`).
  - *Re-entrancy & memo cache:* `Medium` drops its lock before calling `receive`/`radiate` (`S/channel.rs:370-389`); `rf.tx` takes/drops `TxPlan`'s lock per call (`M/channel.rs:214-215`), so loopback `receive → hear → radiate` does not nest internal locks. Memo-cache rules (1)–(4) hold, with one `RootInstant` caveat (m2).
- **v1 Blocking findings status (VERIFIED against `36-dispositions.md` & code):**
  - *Closed (7/10):* F-B1 / N-B-3 (Q7 shift stage → `lo_offset_hz`, Q7′); A-B1 / A-B2 / N-B-1 (Q5 skewed `SampleClock` → device clock in MockRadio, Q5′, Kernel untouched, S4 last); A-B4 (RM-23 delay override → Q8 declared vs applied in capability/Manifest); N-B-4 (`measure_device.py` → `python/tools/`, `sim.radios` in `v58_10`, per-chain PA safety check).
  - *Reopened / incomplete (3/10):* F-B2 / A-B3 / N-B-2 (S2 resampler CH-9 & gate) are closed for S2 alone, but reopened by **S4** (B1) and underspecified for **C2** (B2).
- **EA-16 / specs, KL, Kernel, freeze:** No Kernel change needed (VERIFIED). All new refusals map cleanly to `RunEnded` (`validate`/`prepare`/`arm`/`run`) without new exception types (`design/16-easy-api.md` EA-10/EA-16). Gaps found: S4's post-freeze `field` signature change (B1), missing `KL-20` & `KL-18` updates, and `EA-16` vs `EA-10d` citation (M3).
- **Over-engineering:** v4 is lean overall after owner's cuts; one redundant validation rule (`pa_table` identical `in_dbfs` grid across points, m1) should be dropped.

---

## 3. Ranked Findings & Concrete Fixes

### Blocking

- **B1 — S2 budget violates CH-9/MA-30 under S4, and S4 breaks `Medium::field` after freeze** *(VERIFIED: `36-sim-impairments.md` §6.2, §12.2 #25, §18; `crates/ezsdr-kernel/src/time/rational.rs:65-67`)*
  - *Problem:* (1) Under `d(V) = V(1+ε)+o`, true-time path delay is `D·T/(1+ε)`. Nominal `W_p` lets RX read unfinalized TX samples at `ε > 0` (Scenario 1); §12.2 omits `W_p`. (2) §18 puts S4 after the v4.0 freeze, yet §12.2 #25 replaces `field`'s `rx_ratio` parameter with a map in S4.
  - *Fix:* (a) Define `field`'s `rx_ratio: Rational` (added in S1b) as **true root ticks per RX sample**. In S4, pass `Rational::new(ratio.num()*G, ratio.den()*(G+p))` (`Rational::new` reduces in `u128` with no `2^31` cap; `2^31·10^9 < u64::MAX`), which computes `d⁻¹(L − (k + D_rx)·ratio) = a − k·ratio·G/(G+p)` exactly with **zero** post-freeze change to `field`. (b) Have S2's `Medium::join` take effective TX/RX delay durations (exact ticks/`Rational`) so S4 passes `D·T/(1+ε)` (floored) into `W_p` without changing `join`; add `W_p` to §12.2.

- **B2 — S2 window on `FrontEnd` ports drops LO leakage/EOB tails, and path-level `Δf = 0` bypass breaks multi-tone ports** *(VERIFIED: `36-sim-impairments.md` §6.2, §8.8; `M/channel.rs:95,107`; `M/lib.rs:3016-3027`)*
  - *Problem:* `ChannelModel.clock` is `None` until first `admit`, and gaps/EOB tails have no active segment; iterating active segments skips `radiate` calls that emit LO leakage or EOB FIR tails (Scenario 2). Path-level `Δf = 0` bypass skips filtering for `Δf ≠ 0` tones emitted alongside `Δf = 0` on the same port (or across a burst retune inside the window).
  - *Fix:* (a) Populate `ChannelModel.clock` in `TxPlan` at `arm` (`M/lib.rs:3021`). Clarify that a `FrontEnd` coupling's `tx_channel` without a TX stream is refused at `prepare` (or cannot radiate). (b) For a `FrontEnd` radio, S2's window iterates every sample of `port`'s clock in `[a − D_p − W_p, a − D_p + W_p]` regardless of active segments. (c) Make §6.2's `Δf = 0` bypass per-component (or require no `FrontEnd` and uniform `Δf = 0` across the whole window).

### Major

- **M1 — `field` stop-on-error holes & `Iq::ZERO.unit()` NaN** *(VERIFIED: `36-sim-impairments.md` §8.2, §8.7, §8.8; `stepping.rs:17-24,193-203`; `M/lib.rs:1597-1611`)*
  - *Problem:* (1) `Air::hear(f, k)` does not explicitly reject non-finite `f` (silently returns 0). (2) `Air` must propagate inner `tx_fe.radiate` errors naming `tx_radio`/`tx_model`, and `Medium` must `out.clear()` before every `radiate` call. (3) §8.7's "step の順に依らない" is false for `KC-30: <fragment>` when two receivers hit a failing `tx` FrontEnd in one round (Scenario 3c), and `stop_at`'s early `?` on `emit_rx_until` skips `rx_finish` and `medium.release(..., Floor::Never)`. (4) In `lab.iq_mixer`, `Iq::ZERO.unit()` is `NaN` unless defined, and `taps.len() - 1` underflows on empty `taps`.
  - *Fix:* Check `f.is_finite()` in `Air::hear`; capture and return inner `radiate` errors through `Air`; `out.clear()` before `radiate`; specify `Iq::ZERO.unit() == Iq::ZERO` in `ezsdr-sim` and reject empty `taps` in `lab.iq_mixer::make`; note the `KC-30` first-receiver-wins Ceiling in §8.7 / KL 新 E #10; still release `Floor::Never` in `stop_at` on `emit_rx_until` error.

- **M2 — S2 × C2 wall-clock cost is 10–30× higher than §11's estimate** *(INFERRED from `M/channel.rs:214-240`, `36-sim-impairments.md` §8.8, §11)*
  - *Problem:* Without sliding-window reuse of `radiate(port, t_k)` across adjacent RX samples, S2 multiplies C2's per-sample cost by 32–90× (Scenario 4), and `lab.iq_mixer` heap-allocates `past: Vec<Option<Tone>>` every call.
  - *Fix:* Accumulate `y` in a loop in `lab.iq_mixer` (zero allocation). In S2, cache/reuse `radiate(port, t_k)` across consecutive RX samples of a block/window in `Medium` (adjacent samples share ~31/32 TX grid instants) — ~30× speedup without changing `FrontEnd`.

- **M3 — Missing `KL-20` / `KL-18` updates and `EA-16` vs `EA-10d` spec citation** *(VERIFIED: `KNOWN_LIMITATIONS.md:278-297`; `design/16-easy-api.md:107`; `python/ezsdr/session.py:41,1718`)*
  - *Problem:* (1) `sim.radios` naming an output id passes `validate` (`KA-4`) and fails at `arm` — same ceiling as `sim.channel`/`sim.faults`, but `KL-20` is omitted in §18. (2) `Stage` reproducibility limits (§7.3: self-declared `hash`, external crate outside `po_11`, index-`i` RNG shift) are absent from `KL-18` (KL 新 E covers only `FrontEnd`). (3) §4.6/§15 place the unknown-model Python hint in `EA-16`, whereas `NX3_HINT` lives in `EA-10d` (and runs on `connect()` only, not `ezsdr.run()`).
  - *Fix:* Add `KL-20` (S1a) and `KL-18` (U) to §18's KL table; change §4.6/§15's citation from `EA-16` to `EA-10d` (keeping `EA-18` for `sim.radios`).

### Minor

- **m1 — Redundant `pa_table` `in_dbfs` column-equality check (over-engineered)** *(VERIFIED: `36-sim-impairments.md` §4.4, §10)*
  - *Problem:* §10 interpolates `pa_table` outputs evaluated at `u`, so §4.4 refusing points whose `in_dbfs` grids differ adds unnecessary friction for real gain/frequency sweeps.
  - *Fix:* Remove the cross-point `in_dbfs` equality check; validate only strictly increasing finite `in_dbfs` per point.

- **m2 — Memo-cache `RootInstant` unreduced-fraction pitfall & `stage::check` coverage** *(VERIFIED: `S/channel.rs:124-129,174-205`; `36-sim-impairments.md` §8.5)*
  - *Problem:* `RootInstant` is not reduced (CH-3), so keying a cache by `(num, den)` misses hits across differing clock denominators; `BTreeMap<RootInstant, _>` works via value-based `Ord`. Also `stage::check` currently says it cannot catch lock-reentrancy.
  - *Fix:* Document `BTreeMap<RootInstant, _>` (not `(num, den)`) in `FrontEnd`'s doc, and have `stage::check` run a loopback `receive → hear → radiate` call plus `k = W`, `k = W+1`, `c = tx_channels` boundary checks (keep the helper ~50 lines).

- **m3 — Unassigned TX channel in `FrontEnd` `D_tx·T_tx` minimum** *(VERIFIED: `36-sim-impairments.md` §6.2, §8.5; `M/lib.rs:2861`)*
  - *Problem:* A layout TX channel in no TX stream has no clock (`T_tx`).
  - *Fix:* Define the S2 budget min as "over TX channels assigned to a TX stream" (0 if none).

---
*Skipped / not checked:* no code built or executed; UHD 4.10 source inside the container and `plan/maintenance/33-radio-generality.md` were not re-read. *Key risk:* S2 × C2 wall-clock cost and `lab.iq_mixer` on actual LFTX/LFRX hardware remain unmeasured (KL-6).
