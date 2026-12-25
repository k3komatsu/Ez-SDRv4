# Simulation and Mock — pre-freeze review

**I would change two Kernel contracts before freezing, and simplify several Simulation contracts before researchers start depending on them.** The biggest risks are replaying a different experiment from the one recorded, and a simulation producing plausible samples under substantially different assumptions from those the researcher intended.

I found no reason to move propagation, radio hardware descriptions, or impairment models into the Kernel. Keeping them outside it remains a good decision.

This was a read-only source review. I edited nothing and ran no builds, tests, benchmarks or hardware experiments. **VERIFIED** means I traced the behaviour in source. **INFERRED** means the consequence follows from that implementation or a proposed future use, without an executed reproduction.

## 1. What can be simpler or go?

### SIM-01 — Remove the second way to specify arm order

**Q1, Q2, Q3, Q4 · Before freeze · VERIFIED**

**Evidence.** SB-39, decision B6 in `design/03-spec-and-binding.md:350`, `plan/phase2/00-overview.md:196`, `crates/ezsdr-kernel/src/module_api.rs:514`, `crates/ezsdr-kernel/src/plan/compile.rs:166–192,278–286`, `crates/ezsdr-mock-radio/src/lib.rs:704–714`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:417`.

There are two dependency languages. `ezsdr.arm_order` names fragments, while a Provider's `arm_after` names instance resource IDs. The former refuses a dangling edge. The latter silently discards it.

The original decision assumed a Provider would need to declare dependencies such as the PPS source. Today's Mock takes them from the user's selector. Today's UHD Provider supplies an empty list.

**Failure scenario.** A researcher renames the PPS source in a multi-radio profile but misses an `arm_after` reference. The dependency disappears. Lexicographic order decides which radio arms first. Simulation can still show perfectly aligned samples because the radios share virtual time.

**Smallest change.** Keep `ezsdr.arm_order` as the one explicit representation. Remove the Mock selector and the `ProviderInstance.arm_after` field. A future discovery tool can generate the explicit edges.

**Cost.** Existing profiles and the PPS acceptance fixture need conversion. A future Provider wanting to discover dependencies must supply them through profile construction. Removing the public Kernel field and changing SB-39 after freeze would be incompatible.

### SIM-02 — Use one transmit-delay table

**Q1, Q2, Q4 · Can follow at the Kernel level, preferably before public profiles proliferate · VERIFIED**

**Evidence.** M13, MR-27, MR-44, CH-13, `schemas/sim/radios.v1.json:208–235`, `crates/ezsdr-sim/src/radios.rs:426–444,812–826`, `crates/ezsdr-mock-radio/src/lib.rs:3577–3607`, KL-16.

`loop_delay_samples` and `tx_delay_samples` are mutually exclusive. Both feed exactly the same transmit-channel delay calculation. Neither identifies a receiver or a path.

The original M13 assumption was reasonable when the evidence supplied only a combined delay. The system now supports independent receive delays, multiple radios, different rates and multiple paths.

**Failure scenario.** A researcher measures a 44-sample A→A loop and enters it as `loop_delay_samples`. A→B also acquires that delay. Adding a separately measured receive delay on A can count part of the original loop twice.

**Smallest change.** Keep `tx_delay_samples` and `rx_delay_samples`. Have the measurement importer put a combined measurement on TX explicitly and record the assumption in the measurement provenance. Deprecate the loop spelling.

**Cost.** Users lose the convenient name for a combined measurement. Existing documents need migration if the spelling is eventually removed. This belongs to the Simulation Vocabulary.

### SIM-03 — Stop asking for configuration that does not affect the model

**Q1, Q2, Q4 · Can follow · VERIFIED**

**Evidence.** Phase 8 P1, `plan/phase8/33-channel*.md` D5 and D9, MR-2, `crates/ezsdr-radio/src/channels.rs:177–195,517–535`, `crates/ezsdr-radio/src/x3xx.rs:436–439`, `crates/ezsdr-server/src/catalogue.rs:293–331`.

The X3xx description accepts lists of master clocks, images, link counts and link speeds. The clock accepts one value. Image supplies a speed default. The layout retains the first image and link count, but the performance calculation uses the slowest speed. Two links do not buy additional capacity.

The conservative single-link envelope has a sound rationale. The configuration surface suggests a more detailed network model than exists.

**Failure scenario.** A user changes `links` from one to two to test a higher-rate experiment. The same refusal comes back. In a mixed-speed setup, an otherwise idle slow device can constrain the fast one.

**Smallest change.** For Mock, expose the effective transport budget through one authoritative setting. Treat image, link count and fixed clock as hardware-discovery information where needed. Derive the Mock setting when importing a hardware profile.

**Cost.** Less literal correspondence between handwritten Mock and UHD selectors. Anyone relying on the descriptive fields for inventory must keep that information separately. Keep the conservative bound until measurements support replacing it.

### SIM-04 — Simplify the RF front-end contract around actual channel dependencies

**Q1, Q2, Q4 · Can follow · VERIFIED mechanism, INFERRED experiment**

**Evidence.** CH-9, CH-14, CH-15, `plan/maintenance/36-sim-impairments.md:210–212,326,348`, `crates/ezsdr-sim/src/frontend.rs:108–122`, `crates/ezsdr-sim/src/channel.rs:612–641,975–997`, `crates/ezsdr-sim/tests/sim_channel.rs:1534–1561`.

The front-end design promises convenient pass-through defaults. Its causality calculation assumes that a front end may read **every transmitting channel**. Those two properties interact unexpectedly.

**Failure scenario.** A 1 MS/s X3xx transmitter has its usual 45-sample delay. Add a second transmitting stream at 200 MS/s. Without a front end, the first path has ample interpolation budget. Register a front end that uses only the default methods. The shared minimum delay becomes 225 ns, below the first stream's 1 μs sample period. With zero propagation and receive delay, the first path switches to zero-order hold.

A previously rejected out-of-band component can now alias into the capture. The pass-through test explicitly uses `Receive::ZeroOrderHold`, so it does not establish equivalence for these different grids.

**Smallest change.** Give the ordinary pass-through case a representation that does not grant cross-channel reads. Require an explicit declaration for a model that mixes channels, retaining today's conservative calculation for those models.

**Cost.** One additional distinction for front-end authors. Alternatively, remove the implicit pass-through promise and expose the degraded interpolation at connection time. Do not simply enlarge the window, which would violate CH-9.

## 2. Decisions whose premises have changed

### SIM-05 — Fault injection still assumes a fragment identifies a fault destination

**Q2, Q3, Q4 · Can follow · VERIFIED**

**Evidence.** Phase 2 Y5 and Y9, spec 08 S1 and SE-3–SE-5, MR-20–MR-22, MR-46, `crates/ezsdr-sim/src/lib.rs:118–126,163–173`, `crates/ezsdr-mock-radio/src/lib.rs:1274–1285,1345–1357,3525–3530`, `crates/ezsdr-mock-radio/src/rx_replay.rs:45–64`, KL-20.

Having each model apply its own faults was a good way to avoid a FaultInjector Module. The missing option was to resolve faults against the bound models and streams before starting.

A fragment now represents potentially many devices and streams.

| Experiment | Actual behaviour |
|---|---|
| Fault targets the capture recorder | Validation accepts its fragment name. No radio applies it. |
| Two RX streams are running | The lowest-numbered eligible stream gets the fault. |
| An earlier stream is added to an experiment | An unchanged fault can move to the new stream. |
| Sequence error during receive Replay | The record has no sequence to damage. The fault is ineffective. |
| Overflow on `ideal` | The fault can be recorded as applied with zero lost samples. |

The fault record contains no stream identity. A successful Run is weak evidence that the intended recovery mechanism was exercised.

**Smallest change.** Resolve the existing document against the assembly before RUN. Reject unsupported targets and incompatible fault mechanisms. Add an optional stream selector, require disambiguation for multiple eligible streams, and record the resolved destination and outcome.

**Cost.** Some currently accepted fault documents will fail. A server-side check can use the profile and descriptions it already has, without adding radio knowledge to Kernel admission. A richer Vocabulary document can be versioned separately.

### SIM-06 — A seed does not isolate experimental variables

**Q2, Q4 · Can follow · VERIFIED**

**Evidence.** Spec 08 S4 and SE-6, M12, CH-5, MR-34, `crates/ezsdr-sim/src/channel.rs:598–605`, `crates/ezsdr-mock-radio/src/lib.rs:1692–1728,3565–3574`, `crates/ezsdr-sim/src/frontend.rs:22–32`, KL-18.

The original choice was between a global generator and named streams. There is a useful third option now demonstrated by the RF front end. Randomness can be addressed by a stable identity and an index.

**Failure scenario.** Two trials compare an algorithm with and without one injected overflow. They use identical seeds. The overflow skips noise draws, changing every subsequent noise sample on that channel. Likewise, restarting stream 0 changes which LO phase stream 1 receives at its next restart because retunes share one generator.

Both trials reproduce individually. They do not provide the controlled comparison the researcher likely intended.

**Smallest change.** For a new model version, index receiver noise by channel and sample position on the same clock. Give each channel its own retune stream. Reuse the existing indexed-draw machinery.

**Cost.** Different historical sample sequences, plus a decision about sample identity across restarts. Keep the present generator available for reproducing old recordings. Avoid changing its meaning in place.

### SIM-07 — The interpolation window is bounded in time but can be enormous in memory

**Q2, Q4 · Can follow · VERIFIED calculation, INFERRED resource failure**

**Evidence.** C3 and C11, CH-15, MR-3, `crates/ezsdr-radio/src/channels.rs:538–555`, `crates/ezsdr-sim/src/channel.rs:773–829,975–997,1147–1173`, KL-19.

The expanded channel model budgets look-ahead using physical delay. That keeps the simulation causal. The original performance argument was based on ordinary radio rates and relatively small windows. The `ideal` profile admits a substantially larger domain.

**Failure scenario.** Configure `ideal` TX at 1 GHz, RX at 1 Hz and a path with 16 seconds of delay. These values fit the individual limits. Once the window is fully populated, CH-15 gives

\[
K=\left\lfloor\frac{2(16\,\mathrm{s})}{1\,\mathrm{ns}}\right\rfloor+1
=32{,}000{,}000{,}001
\]

transmit points per receive sample.

`Ring::cover` stores a vector of tones for every point, including empty ones. A nominally tiny receive experiment can exhaust memory or spend an impractical time executing one step. The callback livelock cap cannot interrupt that step.

**Smallest change.** Calculate the maximum point count with the actual grids and delays before evaluating the first block. Reject an excessive aggregate window with the coupling index, estimated point count and the settings responsible. Keep the limit in the simulator.

**Cost.** Some extreme experiments require a different model or a deliberate resource allowance. This is a smaller solution than implementing a general-purpose multirate resampler.

## 3. What will hurt once frozen?

### SIM-08 — Session replay omits inputs to the simulation scheduler

**Q2, Q3, Q4 · Before freeze · VERIFIED omission, INFERRED divergent replay**

**Evidence.** RS-15, RS-20, NX-5, NX-13, Phase 3 Z10, `plan/phase6/00-overview.md:75,96`, Phase 10 P10-6, `crates/ezsdr-kernel/src/session.rs:132–145`, `crates/ezsdr-kernel/src/coordinator/stepping.rs:458–501,550–576,617–627`, `crates/ezsdr-exec-native/src/lib.rs:317–345`, `python/ezsdr/session.py:1402–1426`.

**This is my highest-priority finding.**

Phase 6 concluded that replay could be implemented by a frontend advancing to each admitted entry's time and submitting it again. A Session then had no components of its own. Phase 10 changed that premise.

`advance_to` schedules a wake at the requested horizon. That wake runs a complete round, including components. Neither an advance nor a wait is a Session action-log entry. NX-13 explicitly conditions determinism on the same `until` sequence.

**Failure scenario.** A deterministic component emits a response the first time it is stepped at or after a threshold. An interactive user advances through that threshold between two logged submissions. A replay frontend skips that intermediate advance. With no intervening natural wake, the component responds later. The response can now miss a MockRadio deadline. Its implementation, seed, input bytes and admitted Session entries are identical.

Keeping waveform bytes does not recover that missing scheduling input.

**Smallest change.** Record the ordered client operations that advance virtual time, including the actual return boundary of an event wait, interleaved with submissions. Replay can then reconstruct the externally induced rounds. There is no need to record every internal step.

**Cost.** A larger Session record, particularly for clients polling frequently. Changing the closed Session/Manifest schema and RS-20's replay definition later runs into OV-12. A separate frontend trace could be added later, but existing v4.0 Manifests would remain insufficient.

The cheaper alternative is to narrow the replay guarantee before freezing and explicitly exclude component-bearing interactive Sessions from exact replay.

### SIM-09 — Make callback handles belong to their Authority

**Q3 · Before freeze · VERIFIED**

**Evidence.** TM-16c, SE-10, `crates/ezsdr-kernel/src/time/authority.rs:7–18,59–62`, `crates/ezsdr-kernel/src/time/domain.rs:387–411`, `crates/ezsdr-sim-engine/src/lib.rs:89–110,135–141`.

A `ScheduleHandle` is a public, constructible triple of root ID, tick and insertion ordinal. Fresh clock registries allocate the same first root ID. Fresh Simulation Engines begin with ordinal zero.

**Failure scenario.** A Rust embedding retains a handle from an earlier Simulation Run or mixes a parent and child Run's handles. Both engines have their first callback pending at the same tick. Passing the old handle to the second engine cancels its unrelated callback and returns success.

The deterministic allocator makes this collision straightforward. No concurrency is needed.

**Smallest change.** Make `ScheduleHandle` opaque and include an Authority-instance identity checked by `cancel`. Keep the ordinal local and deterministic for callback ordering. The identity need not enter recorded experiment data.

**Cost.** All Authority implementations and their test doubles need a common way to construct handles. Changing the current public struct's fields or construction rules after freeze is a Rust API break.

This issue is distinct from cancelling a receive booking. A scheduler wake is an implementation detail, and cancelling one does not cancel the operation it was meant to service.

### SIM-10 — Keep the next radio family out of the X3xx description

**Q1, Q2, Q3 · Can follow · VERIFIED current restrictions, INFERRED future integration**

**Evidence.** Phase 7 T11, Phase 8 P1, design 33 D1, D5, D6 and D9, `crates/ezsdr-mock-radio/src/profile.rs:17–41,91–159`, `crates/ezsdr-mock-radio/src/lib.rs:670–725,2153–2156,2427–2435`, `crates/ezsdr-radio/src/device.rs:8–26,57–98`, `crates/ezsdr-radio/src/channels.rs:177–195`.

Moving coercion into shared Radio Vocabulary code was the right decision. The resulting description still combines several independent choices.

| Future | Where today's assumptions surface |
|---|---|
| B210 | X3xx board/slot layout, fixed clock and decimation constructor |
| N310 | X3xx front-end identity and clock-to-rate calculation |
| X410 at 100 GbE | The selector accepts 1 or 10 GbE only, and the performance function assigns every speed ≥10 the same 800 MB/s budget |
| Unknown, probe-described radio | Only `X3xx` and `Ideal` are admitted. `ideal` cannot express measured bounds with an honest fidelity claim. |

There is also a smaller mathematical obstacle. `Grid::Step` describes multiples of the step measured from zero. A probe reporting 0.25 through 3.75 dB in 0.5 dB increments cannot be represented by that grid. `contains(0.25)` fails.

**Smallest change.** Introduce one Radio Vocabulary constructor for a data-driven description. Separate exact rate choices, anchored ranges, channel constraints and transport limits from X3xx-specific packet, startup and Replay behaviour. Keep the latter in the measured family implementation. Accept explicit probe provenance and mark unverified behaviour accordingly.

**Cost.** A second constructor and meaningful validation of probe data. Probe ranges alone cannot establish timing, shared-resource constraints or hardware parity. Do not silently inherit X3xx timing or claim measured fidelity for such a profile.

The existing opaque BindingProfile environment and Provider coercion API are sufficient starting points. I would not enlarge Kernel `Value` for this.

## 4. What surprises a user?

### SIM-11 — A refused frequency change is subsequently readable as the frequency

**Q3, Q4 · Can follow for the Python remedy · VERIFIED**

**Evidence.** KC-25, KC-27, RM-21, MR-18, `crates/ezsdr-kernel/src/coordinator/admission.rs:304–321`, `crates/ezsdr-radio/src/staging.rs:2510–2534`, `crates/ezsdr-mock-radio/src/lib.rs:3169–3180`, `python/ezsdr/session.py:521–549,1354–1356,1455–1463`.

**Failure scenario.** A researcher streams at 1 GHz, attempts to set 1.1 GHz, catches `Rejected`, then reads `sdr.rx_channels[0].frequency`. Kernel admission already updated its configuration. The property can report 1.1 GHz while MockRadio continues to generate the original signal.

The distinction is documented. The ordinary Python property still makes the wrong interpretation very easy, especially when a notebook automatically annotates captured data.

**Smallest change.** Expose the Kernel table explicitly as admitted configuration. For radio-facing readback, return the applied or staged value with its status where known, and report unknown when it cannot be established. The existing segment records already contain the receive configuration used.

**Cost.** Additional Provider status reporting and a Python migration. Replacing KC-27's admission semantics globally would be a much larger change. I would leave that table intact and fix its use as readback.

### SIM-12 — The default loopback silently disconnects a valid second channel

**Q2, Q4 · Can follow · VERIFIED**

**Evidence.** Phase 6 S7, EA-9, `crates/ezsdr-server/src/catalogue.rs:293–331`, `python/ezsdr/session.py:1748–1772`, `crates/ezsdr-sim/src/channel.rs:680–699,773–785`, MR-35.

**Failure scenario.** A student starts with the built-in profile and selects logical channel 1 on stream 0 for both directions. The default layout contains that channel, so the choice is valid. The only coupling is TX channel 0 to RX channel 0. The selected receiver has neither a path nor noise. It returns valid zero-valued samples.

The same confusion appears in a two-channel experiment where one column is always zero. No continuity error is appropriate because the simulated receiver really is receiving silence.

**Smallest change.** Make the default profile's one connected pair explicit at connection time. Warn when a selected receiving channel has no incoming coupling, noise or applicable front-end source. Include the logical channel and the relevant profile key.

**Cost.** A warning for deliberately silent controls, which should be suppressible. Automatically wiring every selected channel together would change experiments and conceal genuine isolation, so I would avoid it.

---

## Concrete futures that do not require a new Kernel feature

I checked the following separately because an apparent missing operation is not necessarily a freeze blocker.

| Future | Assessment |
|---|---|
| Cancel one booked receive segment | **Can follow.** `start()` returns the admitted entry with dispatched `ActionId`s. Mock currently converts the booking to its own arrival sequence and stores snapshots and bounds under that sequence. Retain a mapping and add a Radio Vocabulary cancellation verb, with explicit refusal once the device has committed the segment. Use a lossless representation for the `u64` ID because `Scalar::Int` is signed. See `python/ezsdr/session.py:661–708`, `crates/ezsdr-mock-radio/src/lib.rs:2526–2559`, `crates/ezsdr-radio/src/timeline.rs:121–155`, RS-13a and RS-49. |
| Change frequency at a set time during a stream | **Can follow through a separate declared operation.** Frequency currently declares `Cold` for every radio, and staging rejects an instant. `HardwareTimed` already exists, but changing the existing key's class globally would impose that meaning on incapable radios. Introduce a separately declared timed operation with capability, lead, coercion and RF-envelope checks. Preserve ordinary stopped-stream staging. See design 33 D6, Phase 8 note 47, UC-6, `crates/ezsdr-radio/src/lib.rs:247–260` and `staging.rs:2510–2524`. |
| GPU Processor | **No immediate Simulation Kernel blocker established.** `BufferRef` is opaque and `SampleBlock` has private storage, so a future constructor can attach a device-buffer lifetime owner. Placement and copying remain explicit. GPU simulation must either reproduce its outputs under NX-13 or refuse that execution class. See SC-7–SC-11, `crates/ezsdr-kernel/src/stream/block.rs:182–205,292–306`, and Phase 10 A4. |
| Replay a recorded Session | **Needs the SIM-08 decision now.** There is also a separate build-identification limitation. Mock and Engine currently hash release strings, and user-stage hashes are author-supplied labels. Matching a profile and seed alone cannot establish that the same implementation ran. See SE-8, CH-11, KL-28 and `crates/ezsdr-sim/src/stage.rs:214–240`. |

## The three I would do first

1. **SIM-08 — Settle the Session replay guarantee.** The original reason for deferring it predates components inside Sessions. Missing scheduling history cannot be recovered from an old Manifest.
2. **SIM-01 — Remove `arm_after`.** This reduces the frozen Kernel surface, eliminates two different treatments of misspelled dependencies and retains explicit PPS ordering.
3. **SIM-09 — Scope callback handles to their Authority.** A small in-process type change now prevents an unrelated callback from being cancelled successfully.

Immediately afterward I would address fault targeting and the interpolation resource bound. Both can invalidate otherwise successful research workflows without requiring a Kernel redesign.

## What I looked at and found sound

- **Virtual-time ownership.** The Engine's ordered callback queue, exact scheduling conversion, blocking wait's ceiling conversion and callback destruction outside the lock are appropriate. Keep the common virtual root. Per-device drift does not currently justify changing the Kernel.
- **Channel finality.** MR-14 and CH-9 correctly put publication strictly after the last sample. The alternatives involving transmitter-first execution or publishing future samples would introduce dependencies on stepping order.
- **Shared radio rules.** Keeping coercion and the booking timeline in the Radio Vocabulary preserves the most valuable part of Mock/hardware parity. Retain the explicitly unconstrained `ideal` profile as a separate algorithm-development tool.
- **Receive Replay.** The decision to use finite receive segments and deliver ordinary blocks after readout is materially simpler than adding device DRAM management to the Kernel or giving the recorder responsibility for radio commands. I reviewed the rejected alternatives in `plan/phase8c/02-rx-replay.md:160–181`.
- **Impairment placement.** Keeping environment impairments outside the ExperimentSpec, applying device impairments in Mock and propagation in the shared Medium, and preserving the distinction between declared and applied delays are sound boundaries.
- **Simulation processing budgets.** Phase 5 R4 and Phase 10 P10-4 explicitly leave processor execution time uncharged in Simulation. That is reasonable for reproducibility and simplicity. A successful simulated turnaround establishes no host or GPU throughput guarantee.

## Coverage and exclusions

I examined specs 08, 09 and 11, their decision tables and relevant amendments, Vision §§12–17, 58 and 65, the four Simulation schemas, all three assigned crates with focused tracing of the large Mock implementation, and the connected Kernel, Radio Vocabulary, server, native Executor and Python paths discussed above. I examined the relevant phase overview decisions, including the later channel-layout, streaming-update, receive-Replay and impairment design records, and the pertinent known limitations.

I did not read every acceptance fixture, mutation row, historical review disposition, unrelated phase decision or line of the UHD implementation. I did not independently verify USRP measurements, vendor firmware behaviour or the physical properties of future radios. The B210, N310 and X410 examples are tests of the software's representational assumptions.

I did not open any of the three excluded files.