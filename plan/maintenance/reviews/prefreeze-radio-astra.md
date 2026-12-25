# Ez-SDR v4 pre-freeze review — Radio and UHD

**I would resolve three Kernel decisions before freezing.** Move radio burst accounting into the Radio Vocabulary, preserve the namespace of a dispatched command, and make it possible to reject inherently unschedulable parameter changes during validation.

I also found a concrete runtime admission defect that I would fix before releasing v4.0. A Reactor can submit a radio setting outside its hardware profile, and the check that RS-17 says MockRadio performs is missing.

The largest opportunity for simplification is to reduce the number of behaviours that Radio promises. The project has already made a good start by removing live channel moves and timed retuning. Several mechanisms and public capabilities still reflect those earlier designs.

All findings are from static inspection. **VERIFIED** means I traced the implementation. **INFERRED** identifies a consequence or future hardware scenario that I have not demonstrated experimentally.

## 1. What can be simpler or go?

### R01 — Move `BurstTracker` and `BurstRecord` out of the Kernel

**Q1, Q2, Q3 · Before freeze · VERIFIED**

**Decision challenged.** Spec 02 S11 chose a single Kernel implementation to prevent Mock and hardware from developing different burst semantics. The rejected alternative was a state machine in each Provider.

There is a third option today. Both Providers already depend on `ezsdr-radio`, which owns their shared booking, segmentation, Replay and timeline machinery.

The Kernel itself has no operational consumer of `BurstTracker` outside its stream implementation. It exports the types and registers `BurstRecord` as a document. The Providers create the records and put them in their own Manifest sections.

There is also an immediate correctness problem.

| Counter | Current implementation | Consequence |
|---|---|---|
| `wraps` | Saturates at `u32::MAX` | A two-sample repeat at 200 MS/s reaches the limit in **42.95 seconds** |
| `blocks` | Saturating `u32` addition | At 20 MS/s and 2,000 samples per block, the limit is reached in about five days |

SC-28 and SC-29 promise the counts. Neither saturation is identified in the record. The tracker also counts different things as blocks on the host and Replay paths. Replay constructs synthetic headers from lease commands.

**Evidence:** SC-24–29a, S11, S12; `crates/ezsdr-kernel/src/stream/burst.rs:164–187,249–261,329–343`; `crates/ezsdr-kernel/src/schema.rs:80`; `schemas/burst_record.v1.json:110–115,172–177`; `crates/ezsdr-radio-uhd/src/provider/control.rs:871–875`; `provider/replay/obs.rs:55–94`; `provider/replay/closing.rs:197–227`; `crates/ezsdr-mock-radio/src/lib.rs:1583–1584,3107–3117`.

**Smallest change.** Move the tracker, its state and its record schema together into `ezsdr-radio`. Retain the Kernel's generic timed `TxBurst`, target conversion and late-policy calculation. Make `blocks` a `u64` and derive `wraps` from `samples / waveform_len`, or widen it too.

If moving the types is declined, **at least fix both counters before freeze**.

**Cost.** Rust imports, schema location, tests and several normative references change. A non-radio burst consumer would depend on Radio or justify a shared Vocabulary later. Researchers lose no current operation. After freeze, removal of the exported types and changing the required counter types would break the Kernel contract.

### R02 — Remove `Block` from the supported radio receive policies

**Q1, Q2, Q4 · Can follow under a Radio major, preferably before users depend on it · VERIFIED**

A student connects a Processor using `Block`, expecting the producer to wait. When the Processor falls behind, UHD continues reading and discards samples. Receive Replay does the same, although its samples are already in DRAM.

The current design reports the loss. The problem is the price of supporting this spelling of it.

It requires a sole-link restriction across both receive views, separate discard accounting, pending device-report merging, a second receive cursor, an event per segment and special handling at abort. An ordinary drop-class link already maintains dropped-block counts and carries gaps to consumers.

The receive Replay decision explicitly rejected waiting because it would delay other streams. That premise is persuasive. It also makes the case for removing this mode stronger.

**Evidence:** SC-20–20b, RM-38; `plan/phase8c/02-rx-replay.md:249–250`; `crates/ezsdr-radio/src/rx_link.rs:9–49`; `crates/ezsdr-radio-uhd/src/provider/rx.rs:797–820`; `provider/replay/rx.rs:1014–1033`; `crates/ezsdr-mock-radio/src/lib.rs:1016–1028,3519`; `crates/ezsdr-link-host/src/lib.rs:95–126`.

**Smallest change.** Require drop-class links on radio outputs, including Replay. Recommend `DropNewest` to a consumer that wants to preserve queued samples. Keep `Block` for producers capable of retrying.

**Cost.** Existing radio-to-Processor graphs using `Block` need a policy change. They lose the specific once-per-segment `LINK_BACKPRESSURE` signal and its policy reaction. Drop accounting and the interpretation of terminal loss change. This is a real tradeoff, and a reason to make the decision early.

### R03 — Retire three X3xx selector knobs from the normal user interface

**Q1, Q2, Q4 · Can follow · VERIFIED**

The X3xx profile accepts four lists describing the motherboard and transport.

| Selector | What the implementation actually uses |
|---|---|
| `master_clock_hz` | Only 200 MHz passes |
| `image` | Supplies the default link speed |
| `links` | Parsed and checked, without affecting admission |
| `link_gbps` | Determines throughput and Replay transfer terms |

A user selecting two links may reasonably expect more capacity. Selecting `image=xg` also changes admission implicitly, even though the profile does not establish that the active connection has that speed.

This is residual complexity from design 33 D5 and D9. The timing and transport model has one effective user input here.

**Evidence:** RM-28, RM-32, R13, UR-5, UR-9; `plan/phase8/33-channels-and-streams.md:109–135,160–168`; `crates/ezsdr-radio/src/channels.rs:177–195,517–535`; `crates/ezsdr-radio/src/x3xx.rs:434–439`; `crates/ezsdr-radio-uhd/src/provider/mod.rs:349–353`.

**Smallest change.** Make `link_gbps` the normal explicit transport assertion. Keep the master clock check against the opened hardware. Stop generating the three other fields in ordinary profiles. Preserve old selector interpretation through a compatibility reader if needed.

**Cost.** Users lose the ability to spell redundant motherboard information in the normal profile. Existing profiles relying on `xg` defaults must retain their resolved speed during migration. Record actual device facts separately.

### R04 — Remove stream-targeted channel settings that can change another stream

**Q1, Q2, Q4 · Can follow · VERIFIED**

Design 33 D14 added stream targets for settings because a scheduled update needed a stream to select its `SpecTime` clock when rates differed. The key determined what changed.

That motivation disappeared when note 47 withdrew timed changes.

Today an untimed update addressed to `radio/rx/s0` can stage `radio.tx.c1.gain_db` on an idle transmit stream. Both Providers accept the stream as a valid target, then select the affected channel exclusively from the key.

This is especially surprising for a frontend that constructs targets and keys independently.

**Evidence:** `plan/phase8/33-channels-and-streams.md:192–195`; `plan/phase8/47-no-change-while-streaming.md:14–23`; RM-12, RM-21, UR-26; `crates/ezsdr-radio-uhd/src/provider/control.rs:435–457`; `crates/ezsdr-radio/src/staging.rs:2510–2531`; `crates/ezsdr-mock-radio/src/lib.rs:3169–3180`.

**Smallest change.** Accept channel-setting updates on the radio root only. Preserve stream targets for `Stop`, `start_rx` and `TxBurst`.

**Cost.** Low-level clients using stream-targeted setters must change their target. The normal Python setters already use the root. Future timed configuration can introduce a deliberately scoped operation.

## 2. Which decisions have lost their premise?

### R05 — Reactive radio updates bypass the advertised envelope

**Q2, Q4 · Fix before release, can be fixed without a Kernel change · VERIFIED**

This is the most important implementation defect I found.

Phase 5 R8 and Kernel decision K11 excluded Module-origin updates from the Kernel's Provider coercion call because of a potential deadlock. The decision relied explicitly on the Provider enforcing its own envelope when it applied the update. RS-17 still says MockRadio reruns `coerce`.

The current paths do this instead.

1. A Reactor submits a correctly typed `Cold` update for a stopped UBX receive channel, requesting a gain of 100 dB.
2. Kernel admission checks its declared class, value kind and registered checks. It skips Provider coercion for a Module origin.
3. `Staging::set` checks eligibility and inserts the value. It never checks the gain grid, which ends at 31.5 dB.
4. MockRadio directly uses the snapshot's numeric gain. UHD sends the requested gain to the device. A different frequency or gain read-back is recorded but does not fail configuration.

The RF envelope can impose additional restrictions, but it does not implement the hardware profile. In particular, it does not limit receive gain. The admitted invalid value can also contaminate subsequent control-path coercion because the coordinator builds a new request from the entire admitted configuration.

**Evidence:** `plan/phase5/00-overview.md:96`; RS-17, MA-14, KC-24 steps 8–13, KC-27; `crates/ezsdr-kernel/src/coordinator/admission.rs:199–216,235–269,319–326`; `crates/ezsdr-radio/src/staging.rs:2510–2531`; `crates/ezsdr-radio/src/x3xx.rs:175–181`; `crates/ezsdr-mock-radio/src/lib.rs:1705–1713,3176,3427–3445`; `crates/ezsdr-radio-uhd/src/provider/core.rs:1437–1477`.

**Smallest change.** Have the shared Radio staging path verify the proposed value against the immutable description and staged configuration before insertion. Refuse invalid or off-grid reactive settings explicitly. Include the duplex antenna constraint. Keep the Kernel's deadlock avoidance.

**Cost.** Additional work on control receipt and newly refused Reactor actions. A Reactor that relied on device-side clipping must supply a valid value. The separate issue of admitted configuration retaining a refused value remains.

### R06 — A fixed antenna delay is being advertised without evidence for it

**Q2, Q3, Q4 · Can follow under a Radio version change, preferably correct before publication · VERIFIED**

Decision M13 in spec 09 used a combined X300 timing advance as a simulation approximation. It assigned all 45 samples to TX because there was no evidence for another split. Phase 8 was expected to measure both directions.

RM-23 now gives this approximation physical meaning. A capability constraint can require 45 TX samples or zero RX samples, and the shared description answers with those values for every X3xx board and every rate.

The actual measurement records explicitly call both unmeasured. MockRadio can additionally apply a different measured delay while continuing to advertise the old capability.

A researcher subtracting the advertised TX delay to estimate a one-way propagation time subtracts 45 μs at 1 MS/s or 0.45 μs at 100 MS/s. Neither individual antenna delay follows from a measurement of their sum.

**Evidence:** RM-23, MR-44, spec 09 decision M13; `crates/ezsdr-radio/src/x3xx.rs:207–211,349–351`; `crates/ezsdr-radio/src/channels.rs:610–620`; `crates/ezsdr-radio/measurements/2026-11-30-347D541-a-ubx.json:727–731,1537–1541`; `crates/ezsdr-mock-radio/src/lib.rs:3564–3604`.

**Smallest change.** Remove unmeasured directional delays from hardware capabilities. Keep 45/0 as explicitly identified simulation defaults. Publish calibrated directional delay only when available, with the rate and provenance.

**Cost.** Specifications relying on an unsupported exact delay will cease to match. Simulation results can remain reproducible. Researchers lose a convenient assumption that currently looks like measurement.

### R07 — The conservative link rule has been extended beyond its evidence

**Q2, Q3, Q4 · Can follow · VERIFIED**

R13 correctly rejected multiplying link capacity by the number of links on one USRP. UHD's internal allocation could place heavy streams on the same link.

The multi-device implementation applies a stronger restriction. It sums traffic across all devices and compares it with the slowest device's single link.

For example, two separately connected 10 GbE devices carrying 125 MS/s each require 500 MB/s each. The current calculation refuses the aggregate 1,000 MB/s against 800 MB/s. A 1 GbE device can reduce the entire bundle to 100 MB/s even when the high-rate stream belongs exclusively to another device.

The 8b design already identified this limitation. Its original rationale does not justify the extension. The code now knows which device owns each stream.

There is also an important distinction between transport admission and sustained throughput. The profile advertises 800 MB/s in both directions, while the measurement rules explicitly exclude sustained host TX from comparison.

**Evidence:** R13, RM-32, RM-35, RM-39, KL-5; `plan/phase8/33-channels-and-streams.md:160–168`; `plan/phase8b/01-device-bundle.md:244,343,388`; `crates/ezsdr-radio/src/channels.rs:191–195,868–919`; `crates/ezsdr-radio/src/measurement.rs:294–318`; `crates/ezsdr-radio-uhd/src/bundle.rs:274–307`.

**Smallest change.** Retain the link speed per device and sum by device and direction. Preserve the conservative single-link rule within each device. Identify the limiting device in a refusal. Treat sustained host throughput as separately measured evidence.

**Cost.** Some previously refused configurations become admissible. They can still overrun a shared host or NIC. The test matrix grows to cover device assignments. No Kernel change is necessary.

## 3. What will hurt once frozen?

### R08 — A command loses its Vocabulary namespace during compilation

**Q3 · Before freeze · VERIFIED**

A Session action carries `{ns, verb}`. Registry lookup uses both. `Action::Command` and `ActionTemplate::Command` retain only `verb: Ident`.

Suppose a second Vocabulary registers `start_rx` for a different operation. Registration permits this. If a frontend addresses that operation to an Ez-SDR receive stream, the compiled command is indistinguishable from Radio's `start_rx`. Both radio Providers dispatch by the bare name.

A scheduled or Reactor-generated command cannot preserve the namespace in the verb either. `Ident` excludes dots.

**Evidence:** RS-13a, RS-14, RS-49; `crates/ezsdr-kernel/src/module_api/registry.rs:51–70,227–230`; `crates/ezsdr-kernel/src/session.rs:226–228,275–277`; `crates/ezsdr-kernel/src/event.rs:1347–1357,1444–1452,1536`; `crates/ezsdr-kernel/src/spec.rs:48–56`; `schemas/action.v1.json:1101–1139`; `crates/ezsdr-radio-uhd/src/provider/control.rs:536`; `crates/ezsdr-mock-radio/src/lib.rs:2527`.

**Smallest change.** Carry the Vocabulary namespace through both command shapes, or use a single qualified verb type. Make receivers match the complete identity.

**Cost.** Existing command producers, templates, schemas and fixtures change. This is worth doing now. A required namespace cannot be added later without changing the frozen document shapes, and an optional one leaves the old ambiguous commands indefinitely valid.

**Cancellation does not need another Kernel Action.** A namespaced `radio.cancel_rx` command can carry a booking reference. The existing `sink.cancel` illustrates the mechanism. Its replay implications are addressed in R11.

### R09 — Validation admits a scheduled retune that every current radio must refuse

**Q2, Q3, Q4 · Before freeze for the general validation fix · VERIFIED**

Phase 10 P10-1 withdrew a proposed `untimed` update class because the Radio keys had become `cold`. That resolved the question of *how* updates apply. It left unresolved whether they may carry an instant at all.

A researcher schedules an in-range frequency change halfway through a capture.

- The key declares `Cold`.
- The schedule passes the class check.
- Resolution always supplies `at`.
- The radio staging path always refuses a setting carrying `at`, even if the stream is stopped.
- The default reaction to `COMMAND_REJECTED` marks artifacts and allows the Run to continue.

The recording can therefore contain the original frequency throughout. The admitted configuration can nevertheless contain the requested frequency.

**Evidence:** `plan/phase10/00-overview.md:14`; `plan/phase8/47-no-change-while-streaming.md:14–23`; RM-21, UC-3, UC-6, KC-17, KC-27; `crates/ezsdr-kernel/src/spec.rs:530–555,1193–1198`; `crates/ezsdr-kernel/src/event.rs:1535`; `crates/ezsdr-radio/src/lib.rs:248–255,275–277`; `crates/ezsdr-radio/src/staging.rs:2510–2517`.

**Smallest change.** Add a generic declaration of whether a key accepts an explicit instant, orthogonal to its update class. Validate scheduled writes against it. Mark today's staged radio keys as untimed-only.

Keep the current decision against implementing live retuning. A future Provider can advertise a separate genuinely timed operation with an explicit phase and queue contract.

**Cost.** `KeyDecl`, validation and descriptor schemas change. Some Runs that currently proceed with an inevitable refusal will fail validation. Deferring the general fix freezes a declaration that cannot express this distinction. A Radio-specific frontend preflight remains possible later, with incomplete coverage.

### R10 — T0 alignment imposes a global synchronization requirement on unrelated streams

**Q2, Q3 · Before freeze if changing the default rule · VERIFIED**

Phase 7 T8 solved a real problem. A scheduled TX burst at T0 could fall between samples on its already registered clock. The solution was to choose T0 on every declared stream lattice.

The decision considered moving the RX origin and registering TX at T0. It did not distinguish clocks that actually need a common launch instant from independently timed streams.

The current coordinator computes one least common multiple across every stream-owned clock on the primary root. Five legal X3xx receive decimations of 251, 241, 239, 233 and 229 produce a lattice period of **3,857 seconds** at 200 MHz. An experiment can wait over an hour for an alignment it never requested.

UHD declares clocks for configured receive streams even when those streams have no linked output at arm. Replay receive streams start off, yet their declarations also participate.

**Evidence:** `plan/phase7/00-overview.md:144`; KC-15, RM-25, KL-65; `crates/ezsdr-kernel/src/coordinator/pipeline.rs:759–782`; `crates/ezsdr-radio/src/x3xx.rs:34–48`; `crates/ezsdr-radio-uhd/src/provider/mod.rs:719–740,776–791`; `provider/control.rs:345–360`.

**Smallest change.** Preserve exact common-grid launch for streams requiring it. Exclude streams that cannot participate at T0, beginning with inactive receive Replay and unlinked RX streams. Decide explicitly whether independent streams should have to share the lattice.

**Cost.** A change to the default calculation changes previously accepted Runs' start instants and potentially their schedule and Manifest. That is not additive. A later opt-in launch model might be possible, but would leave the current behaviour as the permanent default.

### R11 — Give receive bookings a durable identity that a replay frontend can use

**Q3, Q4 · Can follow · VERIFIED**

There are already three different numbers associated with a receive start.

| Number | Meaning |
|---|---|
| `LogEntry.seq` | Session log position, including rejected calls |
| `outcome.dispatched[0]` | Run-wide Kernel Action ID |
| `segments.sequence` | Provider arrival order |

A frontend books three finite segments and wants to cancel the second. The existing start response supplies an Action ID. UHD also retains this ID in the configuration snapshot. The segment record exposes the Provider's sequence instead.

Replaying a Session creates a second problem. Action IDs are allocated across the Run, including component actions. Their allocation can change between executions. A raw reference copied from an old log can select a different operation.

The existing Sink cancellation mechanism already embeds a dispatched ID in `sink.request`. RS-20's instruction to reapply admitted entries does not by itself relocate references inside Vocabulary parameters.

**Evidence:** KL-66, RM-43, RS-15, RS-20, KC-24; `crates/ezsdr-kernel/src/session.rs:108–146`; `crates/ezsdr-kernel/src/coordinator/pipeline.rs:1306–1324`; `crates/ezsdr-radio-uhd/src/provider/control.rs:39–68,559–566`; `provider/core.rs:630–633,736–747`; `python/ezsdr/session.py:705–708,1255–1262`; `crates/ezsdr-sink-capture/src/lib.rs:300–319`.

**Smallest change.** Make the Python start result a Session-bound booking handle, retaining the original entry. Implement cancellation as a Radio command. Record the originating Action ID alongside the segment sequence. Require replay frontends to map old dispatched IDs to the corresponding new IDs for known reference-bearing verbs.

Preserve the existing meaning of `rx.stop()`.

**Cost.** Providers need a targeted cancellation operation, a rule for bookings already issued to hardware, and clear handling of stale or foreign handles. Replay frontends need a small amount of Vocabulary knowledge. The existing command extension point and Provider Manifest sections suffice.

## 4. What surprises a user?

### R12 — Channel order and waveform layout can silently exchange signals

**Q3, Q4 · Can follow, preferably address before users publish experiments · VERIFIED**

Two independent conventions interact here.

**First, the channel list is a set.** A researcher writes `tx={0: [1, 0]}` and supplies two waveform rows in that order. The server accepts the list and translates it to channel membership keys. The resulting stream always uses ascending logical channel number. Its first waveform row goes to channel 0.

**Second, `cf32` has two byte layouts.** The Kernel's `ezsdr.stream.cf32` contract is planar. Radio burst waveform bytes are channel-interleaved. A Processor author copying a two-channel RX block into a generated TX waveform can produce valid finite bytes with the correct size and entirely wrong channel content.

For example, planar `[A0,A1,B0,B1]` is interpreted as frames `(A0,A1)` and `(B0,B1)`.

The Python capture and transmit helpers convert their own arrays correctly. The hazard is at interfaces where a caller supplies an ordered list or raw bytes.

**Evidence:** SC-4, RM-3, RM-13, EA-17; `crates/ezsdr-server/src/initial.rs:40–46,115–130`; `crates/ezsdr-radio/src/channels.rs:685–696`; `crates/ezsdr-radio-uhd/src/provider/rx.rs:855–866`; `provider/control.rs:215–222`; `crates/ezsdr-radio/src/staging.rs:2477–2486`; `python/ezsdr/session.py:266–293,839–859,1656–1668`.

**Smallest change.** Reject noncanonical channel order after resolving aliases, showing the resulting logical order. Give interleaved waveform bytes a distinct documented format identity and provide a shared constructor that converts a planar sample block to a Radio waveform.

**Cost.** Existing users relying on list normalization must reorder their requests. Processor authors incur an explicit conversion when necessary. The Kernel can retain its existing generic waveform reference.

---

## Further hardware and API stress checks

### R13 — Keep X3xx verification out of the general definition of a radio

**Q1, Q2, Q3 · Can follow · VERIFIED implementation, INFERRED future compatibility**

U1, U10 and R11 rely on one device boundary and one shared description builder. Sharing the builder is valuable. The current builder also embeds the X3xx motherboard model, which limits how much of it another radio can reuse.

| Future | Present obstacle |
|---|---|
| B210 | The UHD constructor requires X3xx, a 200 MHz master clock and slot-based front ends. The generic `full_duplex` check is actually an X3xx antenna rule. |
| N310 | The layout and Replay planner assume X3xx slot, port and memory geometry. |
| X410 at 100 GbE | The selector accepts 1 or 10 GbE. Any speed above 10 passed to the performance helper still gets the same 800 MB/s ceiling. |
| Unknown radio with probe-written ranges | `rate_set_matches` expands finite grids, rejects continuous ranges, and requires exact equality with the entire expected set. An additional supported rate can invalidate the whole profile. |
| A radio with shared tuning resources | Current per-channel frequency grids cannot describe cross-channel frequency constraints. |

The exact set comparison makes sense as a regression check for a known FPGA image. Its use as an opening requirement for every future radio would be excessive. The active rate is already read back exactly on every configured channel.

**Evidence:** R11–R13, UR-5, UR-12–13; `plan/phase8/33-channels-and-streams.md:130–135`; `plan/phase8c/02-rx-replay.md:60`; `crates/ezsdr-radio/src/channels.rs:44–71,459–477,504–535,831–865`; `crates/ezsdr-radio/src/device.rs:255–277`; `crates/ezsdr-radio/src/x3xx.rs:436–439,506–514`; `crates/ezsdr-radio-uhd/src/provider/mod.rs:286–300,349–353`; `provider/core.rs:1358–1390,1463–1477`.

**Smallest change.** Keep the exact X3xx profile as a supported, tested path. Extract its motherboard-specific validation from common channel and stream construction. For an experimental profile, accept explicitly supplied ranges and limits, validate selected settings, and record that the claims are user-supplied. Do not grant unmeasured timing, Replay or coherence guarantees.

A probe-generated profile can use existing binding selector lists and maps for simple cases. A richer profile can live in a versioned Provider-owned document. There is no compelling reason to enlarge Kernel `Value` for this.

**Cost.** One additional description source and an explicit distinction between verified and experimental hardware. A range probe cannot establish sustained throughput, shared-LO behaviour or deadline guarantees. Those restrictions still require evidence.

## The three users

| User | Most consequential surprise | Recommended protection |
|---|---|---|
| Student running the first loopback | After a rejected setter, a getter can display the value the radio refused. A successful capture is also insufficient evidence that a scheduled tune occurred. | Distinguish admitted, staged and applied settings in the Easy API. Surface configuration refusals before returning a successful experiment result. |
| Researcher writing a timed multi-channel experiment | A scheduled retune is intrinsically impossible today. Channel order can change silently. Common-lattice alignment can delay unrelated streams. | Reject impossible schedules early, require canonical channel order and restrict common-grid alignment. |
| Radio or Processor author | A reactive setting bypasses the profile grid. A planar RX buffer is a plausible but incorrect TX waveform. A new device inherits X3xx assumptions. | Shared receipt validation, explicit waveform conversion and a separate hardware-description source. |

The getter issue follows directly from KC-27, KL-23 and `python/ezsdr/session.py:520–548`. It is particularly misleading in `python/examples/bench_loopback.py:34–37`, where the printed receive frequency establishes admission, without establishing that the device applied it.

## The three I would do first

1. **R05 — Restore the missing reactive envelope check.** This affects correctness today and undermines the premise of the Mock/hardware parity design.
2. **R01 — Move burst accounting to Radio and fix its counters.** This removes a substantial radio-specific commitment from the Kernel and prevents a demonstrably incorrect research record.
3. **R09 — Make unschedulable settings identifiable before dispatch.** This prevents a successful-looking experiment from running with the wrong RF configuration.

I would also settle **R08** before signing the freeze. Its implementation is comparatively small, and the cost of revisiting command identity afterward is high.

## What I looked at and found sound

- **Shared Provider rules.** The common timeline, staging, layout and Replay arithmetic are worth retaining. Independent implementations would recreate the divergence recorded throughout Phase 8.
- **Fixed channel membership during a Run.** The earlier alternatives involved streamer replacement, queued commands, ownership and recovery interactions. Notes 46–49 make a strong case for the restriction.
- **Separate host and Replay mechanisms.** I would keep both. The rejected alternatives in `plan/phase8c/01-replay.md:135–153` explain why neither universally replaces the other. A graph-wide binding choice is appropriate.
- **Device-bundle ownership.** One ordered device list, one common time-setting procedure and one stream per timekeeper form a manageable initial model. The PPS verification brackets in `set_time.rs` support the limited claim of agreeing time. They do not establish phase coherence, as KL-50 acknowledges.
- **Receive Stop semantics.** Keeping booked future segments is defensible given KC-17's dispatch order. Targeted cancellation is the appropriate addition.
- **GPU compatibility of the receive boundary.** `SampleBlock` has an opaque `BufferRef`, and host bytes are optional. A GPU Processor need not change the Radio receive contract. Generated TX waveforms currently require host bytes (`crates/ezsdr-kernel/src/module_api.rs:920–943`), so zero-copy GPU-generated TX is a separate future limitation. I would not add a GPU-specific Kernel interface now.
- **The closed Action set.** `Command` provides a sufficient extension mechanism for cancellation and many future device operations once command identity is preserved.

## Coverage and limits

I reviewed the Radio and UHD decision tables, relevant Kernel decisions and invariants, connected implementation paths in both Providers, radio schemas and measurement records, Python and server entry points, and relevant decisions from Phases 1–8, 8b, 8c and 10. I followed the linked notes most relevant to channel layouts, timing, feature removal, measurement, booking, memory bounds and Replay.

I did not read every line of the large UHD test modules, every historical review or mutation record, every phase log entry, or every raw bench result. I did not inspect external UHD source independently or verify behaviour against additional radio models. Hardware futures above are design stress cases, not claims of measured compatibility.

I left the three excluded documents unopened. No files were edited, and no builds, tests or hardware operations were run.