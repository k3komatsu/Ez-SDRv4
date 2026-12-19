# Verdict — FAIL

The owner’s C2 direction is implementable. Three blocking contract gaps remain. Two concern the interaction between C2 and S2, and one is an incomplete disposition of Astra B4. I found no demonstrated need to change the Kernel itself.

**Scope.** Read-only review of v4, the three v1 reviews, dispositions, accepted specs and implementation. No builds, tests or edits. `D` = `36-sim-impairments.md`, `P` = `36-dispositions.md` in the supplied cache directory. `M`, `S`, `R`, `K` = `crates/ezsdr-{mock-radio,sim,radio,kernel}/src` respectively. VERIFIED denotes inspected contracts/code or a mathematical consequence. INFERRED denotes a prospective failure in the proposed implementation.

## Blocking

### B1 — A radiating port can have no sampling clock

**Scenario.** Configure two TX channels, stream only tx0 as the continuous LO, couple tx1 to a receiver, and implement `radiate(1)` using tx0. Alternatively, generate an independent spur on tx1. There is a valid `Tone`, but no tx1 sample rate or origin. Even S1b cannot evaluate the overlap gate. S2 cannot enumerate its kernel samples.

**VERIFIED.** MR-31 checks the layout count alone (`M/lib.rs:2910–2914`). Empty streams receive no SampleClock (`M/lib.rs:2859–2869,3024–3027`). The transmitter model learns its clock on segment admission (`M/channel.rs:105–109`). D:191,300,311,401 nevertheless assign every component the port’s rate. The same ambiguity exists before the first IQ burst, when the example already emits LO leakage (D:361).

**Fix.** Define the port grid independently of burst history. Populate it from configured stream clocks at arm, including idle streams. Specify the behavior for a coupled port assigned to no stream and the empty set in the minimum-delay calculation. If that entails a new refusal, include it in §4.6 for owner approval. Pin idle-before-first-burst, unassigned port, and receive-only radio cases.

### B2 — S2 does not fully define its sampling operation or finality boundary

**Scenario.** A port emits the desired carrier, a nearby image, and LO leakage. The desired component has Δf = 0 on an aligned grid. The image requires filtering. At the next sample the desired component disappears, while leakage remains. A path-wide bypass loses the image filtering. Associating components by list position mixes unrelated spectra.

A second case is a fractional budget of 0.225 TX samples. A symmetric window around an instant halfway between samples contains no sample. Rounding the width upward can consume unsettled input. Treating an empty window as silence produces periodic dropouts.

**VERIFIED.** D:182–197 specifies a time-varying sum, a bypass and a zero-budget fallback, but leaves these cases unresolved. D:325 explicitly anticipates sub-sample budgets. CH-9 requires the finality proof at the actual queried instants (`design/11-simulation-channel.md:92–101`).

**Fix.** Define the discrete port grid, enumerate only instants inside the exact budget, and sum each returned component independently using its own frequency and kernel. Define bypass per contribution, including the treatment of neighboring samples whose carrier differs. Specify a causal ZOH fallback for insufficient support, normalization, and exact rounding of the support and horizon. Pin varying list lengths, simultaneous bypass/filter components and fractional budgets on both sides of a grid boundary.

**INFERRED.** The continuous-time inequality at D:192 is sound for nonnegative delays and correctly converted rates. It does not by itself prove the discrete implementation. Fable B2, Astra B3 and Neon B-2 therefore remain partially open.

### B3 — Measured delay conflicts with capability admission

**Scenario.** An X3xx profile declares 45 samples. A measured profile selects 44 at 1 MS/s. A Spec requires exactly 44. Validation sees 45 and rejects it before MockRadio prepares. Conversely, a Spec requiring 45 can be admitted although the simulation uses 44. Returning 44 as an effective narrowing of a fixed 45 is invalid.

**VERIFIED.** `R/channels.rs:561,681–687` builds and coerces a singleton delay capability. `M/lib.rs:547,2828–2839` constructs the tree before prepare and subsequently uses profile coercion. `K/plan/prepare.rs:12–29,210–244` enforces narrowing and re-matching. MA-12 and MA-17 apply (`design/05-module-api.md:169,185`). Parity uses equality (`R/measurement.rs:323,357`). D:89,132,554,576 does not explain how these stages agree.

**Fix.** Specify how the measured table enters the Provider's admission-time description, how the final rate selects the applied delay, and how constraints are checked against that selection. A declared set of possible delays with exact effective narrowing is one candidate, subject to coherent rate/delay matching and the RM-23 revision. Test exact 44, exact 45, absent rate, differing stream rates, parity and Manifest together. Resolve this before S1a. P:43 overstates closure.

## Major

### M1 — `field` errors can be replayed during cleanup

**Scenario.** `receive` reads `k = W+1` halfway through a block. The step fails. Cleanup calls `stop`, which advances through the same unpublished block and invokes the offending model again. A stateful RX stage or noise generator may already have consumed the prefix. A second error prevents the subsequent cut, completion and floor release.

**VERIFIED.** `M/lib.rs:762–789` advances the cursor only after successful publish. `M/lib.rs:3127–3137` calls `advance` again, including on abort. `K/coordinator/ending.rs:409–430` invokes Provider stop. D:343–345 covers the orderly final publish but misses this retry.

**Fix.** Latch a terminal processing failure on the reading Mock. Cleanup must bypass failed sample evaluation, finalize the necessary records and release its floor without invoking user code again. Give `Rf` and `Air` a shared per-evaluation error latch so ignored invalid reads and errors inside nested `hear` cannot disappear. Test ordinary failure, abort, orderly final publish and panic separately.

### M2 — MA-30 does not promise an order-independent failure reason

**Scenario.** Two receivers read the same faulty transmitter in one round, or a model error coincides with device loss. Reversing fragment order changes the first reported failure and potentially the named reader.

**VERIFIED.** MA-30 explicitly returns the first failure in stepping order and continues the other instances (`design/05-module-api.md:288`, `K/coordinator/stepping.rs:16–18,186–188`). D:343 promises more than this mechanism provides.

**Fix.** Limit the independence claim to settled samples and the failing evaluation within each reader. Preserve existing failure precedence. Test two readers and concurrent device loss, comparing unaffected outputs and checking the specified first-error rule.

### M3 — Retention is bounded in time by multiple clocks, not by W stored samples

**Scenario.** A 1 MS/s TX supplies a 1 kS/s receiver with W = 65,536. The RX window alone retains about 65.5 million TX samples, roughly 500 MiB of cf32 payload. Multiple ports, uncoupled LO dependencies, segment granularity and retained timelines increase that amount. `ideal` allows still greater ratios.

**VERIFIED.** D:334–338 correctly lowers floors but understates the storage consequence. `M/channel.rs:134–161` drops whole segments. `R/channels.rs:497–498` allows 1 Hz through 1 GHz. RM-41 accounting remains separate from physical retention.

**Fix.** Express the bound in elapsed time converted to each TX clock, plus TX lookback, path delay, kernel support, pending blocks and whole-segment slack. Include the retained payload consequence in KL E and KL-19. Measure high-rate TX/slow RX, finite bursts and repeated switches. Keep the owner’s W limit.

### M4 — Post-freeze S4 changes an already published interface and model

**Scenario.** Freeze after S2 with `field(..., Rational)` and `reference_ppm` affecting only LO. S4 replaces the ratio argument with a clock mapping and changes the meaning of an existing environment document. Existing callers break and an old Manifest produces different samples.

**VERIFIED.** D:312,495,566,584,588 conflict on this point. The model-version obligation is explicit in `design/11-simulation-channel.md:114`.

**Fix.** Before freeze, use an opaque receive clock mapping initialized with the nominal mapping. Specify S4 as an additive, appropriately versioned simulation model change, with old-document handling. Alternatively settle the interface and semantics before freeze. The device clock implementation itself can remain last.

### M5 — Clock and delay input domains are incomplete

**Scenario.** `reference_ppm = -1000000` gives a zero clock slope, making `d⁻¹` undefined. A negative measured delay permits future reads. A very large delay can overflow `delay + W`. A finite but extreme gain can overflow the derived amplitude.

**VERIFIED.** D:118–149,192,336,461,512 omit these checks from the refusal contract. RM-23 requires nonnegative delays (`design/07-radio-model.md:279`). The denominator estimate at D:512 assumes a restricted ppb range.

**Fix.** Specify checked conversion to ppb, positive representable clock slope, nonnegative integral representable delays, checked lookback arithmetic, and finite derived coefficients. Add each validation or prepare failure to §4.6. State the supported numerical domain used in the S4 proof.

### M6 — Centered TX FIR and the repeat warm-up rule disagree

**Scenario.** A repeat of length L uses a FIR with `center = 1` and a nonzero future tap. The last output needs the first sample of the next period. Saving the last of the prescribed warm-up periods with zero extension yields a discontinuity on every wrap.

**VERIFIED.** D:175–177,222,235 specifies zero extension, finite-memory warm-up and an in-place chunk interface. That interface supplies no future sample at a chunk boundary.

**Fix.** Evaluate the built-in centered TX FIR with explicit left/right halos, circular indexing for repeats and zero extension for finite bursts. Keep the ordinary user-stage interface causal. Pin `center > 0`, `taps > L`, and chunk boundaries.

### M7 — The device-clock loopback oracle is too broad

**Scenario.** A pure frontend uses `rf.at()` to switch gain at an absolute root instant, or derives a deterministic random value from it. Changing offset changes the true evaluation instant of a fixed RX label. The returned bits legitimately change despite equal tunes and zero path delay.

**VERIFIED.** D:260,327 permits this model. D:520,609 requires invariant bits without qualifying it. D:495 also subtracts `k` from a root-tick label where the required displacement is `k·T_rx`.

**Fix.** Restrict the invariant to fixed label schedules, time-invariant models, equal effective carrier frequencies and the stated loopback conditions. Correct #25 to `d⁻¹(L − (k + D_rx)·T_rx)`. Add a time-dependent frontend test with independently computed true instants.

### M8 — The measured-profile recipe can normalize against a suppressed DC bin

**Scenario.** A chirp-derived loop response includes the receiver's DC suppression. Normalizing that response by its value at DC amplifies measurement error or divides by a near-zero bin. Applying `dc_notch` afterwards models the suppression twice.

**INFERRED.** D:87,208–209,529–532 combines these operations without specifying removal of the notch from the fitted response.

**Fix.** Define the measurement reference using unaffected bins or an offset measurement, remove the modeled notch contribution from the fitted FIR, and verify reconstruction against a separate capture. Document the unusable frequency region in KL D.

## Minor

- **Memoization and re-entry.** VERIFIED — D:307–330 and `S/channel.rs:370–389` support the proposed lock order. Add an explicit cache key including operation, port/channel, exact instant and receive frequency where applicable. Require cache hits to preserve error behavior. Test a real bounded cache through loopback, including repeated instants with different frequencies. The randomized checker detects examples of impurity and cannot certify it.
- **Mixer example.** VERIFIED — D:362–365 sums historical samples at potentially different carriers under one frequency. Restrict the example to constant IQ tune throughout its FIR window or group contributions by historical carrier. Define `unit()` for a zero-valued LO sample. Add the limitation to KL E.
- **Cost.** VERIFIED — D:455 counts one `radiate` per path/read, whereas D:197 invokes it at every kernel sample. Cost scales with paths × `hear` calls × kernel samples × frontend reads, plus component filtering. Benchmark that product before committing to block evaluation. KL-19 needs an interim qualification at C.
- **Refusals.** VERIFIED — the established `RunEnded`/Manifest approach fits EA-5 and EA-16 (`design/16-easy-api.md:39,157`). Add the missing ordinary `Make::Stage` factory rejection, illustrated by D:105, to D:140–149. Distinguish a failing submit itself from a subsequent request. Preserve EA-18’s Python vocabulary boundary.
- **KL wording.** VERIFIED — D:595's tune-offset workaround needs the LFRX qualification already given at D:209. A DDC-only retune does not restore an ADC DC component already removed. Also qualify D:193's claim that interpolation always has full support by the actual measured delay and fastest dependent TX clock.

## v1 blocking disposition audit

| Finding | Result | Evidence |
|---|---|---|
| F-B1, N-B-3 | Closed | P:14,69. D:171,182–191 moves LO offset into carrier evaluation. `M/channel.rs:231–240` supports continuous evaluation across repeat wraps. |
| A-B1, A-B2, N-B-1 | Closed for the original mechanism | P:40–41,67. Nominal ratios avoid skew-driven LCM growth and preserve the nominal lattice and head calculation (`K/coordinator/pipeline.rs:756–767`, `M/lib.rs:1736–1739,1934–1944`). S4 still needs M4, M5 and M7. |
| F-B2, A-B3, N-B-2 | Partial | P:15,42,68. The overlap gate, modulated kernel and loop-delay budget address the original premises. B1–B2 remain. |
| A-B4 | Partial | P:43. Measurement scope, nonnegative propagation and declared/applied recording are addressed. Admission remains unresolved under B3. |
| N-B-4 | Closed at design level | P:70, D:524,538. `python/tools` is outside the scan (`crates/ezsdr-acceptance/tests/v58.rs:100–118`). The external-chain check and owner-confirmed bench procedure remain M1 obligations. |

## What can stay simple

**VERIFIED.** The C2 ZOH lookup and retention direction are sound for configured clocks. Subtracting W before both lookup and timeline folding, combining all outgoing horizons with the local RX floor, and lowering the RX floor cover uncoupled LO, switch, repeat, gaps and EOB tails (`M/channel.rs:100–111,117–161,185–197,214–240`). The existing SplitMix64 stream also supports constant-time indexed draws (`S/lib.rs:167–183`).

Keep the opaque `Rf`/`Air` API, one shared W, direct computation and the independent no-reclamation test oracle. Defer generalized cache infrastructure, automatic batching and further model abstractions until measurements justify them. The research project benefits more from precise clock, failure and admission contracts than additional extension mechanisms.