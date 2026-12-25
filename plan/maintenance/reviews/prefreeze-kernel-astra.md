# Ez-SDR v4 Kernel freeze review

**I would delay the freeze.** The time model and the separation between the Kernel and radio implementations are largely sound. The strongest reasons to wait are a reactive configuration path that no longer enforces what its decision record says, a safety check that can silently disappear, and a schedule representation that is already too restrictive for mixed-rate experiments.

I would also remove several mechanisms before accepting the cost of maintaining them indefinitely.

This was a read-only source review. I edited nothing, built nothing, and ran no tests or hardware experiments. **VERIFIED** means I followed the relevant implementation in source. **INFERRED** identifies consequences or future configurations that I could not establish directly.

In the references below, `K/` means `crates/ezsdr-kernel/src/`.

## A preliminary finding about the freeze itself

OV-12 and OV-12a are stricter than the usual meaning of additive compatibility. A new optional field changes a committed schema's shape. Even relaxing a refusal requires a major version unless the relaxation is explicitly reserved.

That matters throughout this review. Several decision tables still describe future optional fields or relaxed checks as additive. Under the actual freeze rules, those escape routes are unavailable.

---

## 1. What can be simpler or go?

### K01 — Remove cross-resource `needs`

**Q1, Q2 · Before freeze · VERIFIED**

**Evidence.** SB-34–36, Vision Part 02 line 60, `K/plan/validation.rs:104–139,513–540`, `K/plan/compile.rs:18–28`, `K/module_api.rs:1174–1210`, Phase 1 D107.

The intended example is a smart antenna that needs a timed GPIO bank belonging to a radio. The matcher finds a bank, reserves it against other requests, and records the resolution in the Manifest.

Neither the peripheral's fragment nor its `PrepareContext` receives that resolution. The operational interfaces therefore give the peripheral no way to discover which bank the matcher selected.

The mechanism already requires a second constraint traversal, cross-instance searching, exclusivity accounting, collision checks, admission-result validation and a separate Manifest map. Its useful result today is a capability-existence check and a reservation.

**Smallest change.** Remove `SubResourceReq`, `ResourceReq.needs`, `AdmissionResult.needs` and their matching machinery. Keep the ordinary resource tree and sub-resource matching. Design peripheral access when there is a real peripheral consumer.

**Loss and cost.** Authors lose declarative cross-instance capability reservations. The future GPIO feature will need an explicit access contract anyway. Removing these document members after v4.0 would be breaking.

This is my strongest deletion recommendation.

### K02 — Stop validating a plan twice

**Q1, Q2 · Before freeze for the rule, implementation can follow · VERIFIED**

**Evidence.** SB-38–39, Phase 1 D99 and D107, `K/plan.rs:15–34`, `K/coordinator/pipeline.rs:288–335,954–982`, `K/plan/compile.rs:47–65`, `K/plan/validation.rs:513–540`.

D99 assumed that `plan()` might be called independently with an invented or stale admission result. It rejected a `Validated` type partly because of the ownership changes that would require.

The production pipeline has since become crate-private. The coordinator runs validation, retains the admission result, checks it, and calls planning itself. Independent access to the stages is exposed under the testing feature.

Nevertheless, planning repeats structural validation, requested-configuration checks, endpoint validation and an admission-result guard. Preparation has a further guard.

**Scenario.** A researcher submits a large graph. Its structure and environment checks are repeated under the same coordinator, while an author must maintain the contract for an independent planning entry point that ordinary callers cannot use.

**Smallest change.** Make the successful validation result an owned, private intermediate of one compilation operation. Preserve the distinct failure stages and Manifest records. Retain the separate preparation checks against actual applied values.

**Loss and cost.** No researcher capability disappears. Tests that manufacture stale intermediate results need restructuring. SB-39 currently requires the repeated work, so release that obligation before freezing it.

### K03 — Delete the recursive placement-word scan

**Q1, Q2, Q4 · Before freeze · VERIFIED**

**Evidence.** SB-13, decision B3, Phase 1 D19 and D30, `K/spec.rs:46–55,798–804,897,1073–1116`, `K/session.rs:338–351`.

The design chose a recursive field-name scan because schema validation alone supposedly allowed hidden placement. D19 subsequently exempted parameter schemas after the scan rejected innocent documents. D30 expanded the exemption to every field called `schema`.

Both the false positives and the escape route remain.

**Scenario.** A Processor has a parameter default containing a scalar map with a key called `environment`. Alternatively, a researcher names a perfectly ordinary graph component `island`. Both names can be legal in their respective types. The pre-parse scan refuses them.

Conversely, a parameter under a field called `schema` escapes the scan.

**Smallest change.** Remove the scan. Enforce the boundary through closed structural types and the actual placement consumer, which already reads the BindingProfile. Keep opaque extension content the owning Vocabulary's responsibility.

**Loss and cost.** Some attempted placement smuggling loses a specialized diagnostic. The existing unknown-field refusals remain. OV-12a otherwise makes admitting the innocent documents a major-version change.

### K04 — Give numerical bounds one spelling and one selection rule

**Q1, Q2, Q4 · Before freeze · VERIFIED**

**Evidence.** B1, SB-5–6, RM-8, `K/spec.rs:453–495`, `K/binding.rs:276–303,541–551`, `crates/ezsdr-radio/src/device.rs:194–212`, `crates/ezsdr-radio/src/channels.rs:1044–1072`.

There are two ways to say “at most x” and two ways to say “at least x”. Even the diagnostic formatter renders them identically.

The radio implementation gives the upper-bound spellings different meanings:

| Request on a grid containing 1, 2, 3, 4 | Selected value |
|---|---:|
| `Max(3)` | 3 |
| `Range { min: absent, max: 3 }` | 1 |

Both are satisfied. Neither selection is reported as coercion.

**Scenario.** Two researchers independently express the same maximum sample rate. They get different sample rates, processing loads and durations.

**Smallest change.** Keep `Eq`, `Range`, `Set` and `Present`. Remove `Min` and `Max`. Specify the selection for a one-sided range, preferably preserving the present `Min` and `Max` choices, and retain a single implementation of each selection.

**Loss and cost.** A caller relying on an upper-only range to select the lowest possible value must supply a lower bound explicitly. Existing documents and builders need migration. Removing enum variants or changing selection after freeze is breaking.

B1 considered a richer predicate language and constraints over lists. It missed the smaller algebra already available in the chosen representation.

---

## 2. Which decisions have lost their premise?

### K05 — Reactive parameter changes bypass the device capability check

**Q2, Q3, Q4 · Before freeze · VERIFIED**

**Evidence.** RS-17, KC-24 steps 8–13, K11, [Phase 5 R8](../../phase5/00-overview.md#L96), [Phase 8 note 47](../../phase8/47-no-change-while-streaming.md#L29), `K/coordinator/admission.rs:195–215`, `crates/ezsdr-mock-radio/src/lib.rs:1692–1714,2542–2560,3169–3179`, `crates/ezsdr-radio/src/staging.rs:2510–2533`.

This is the most important implementation finding.

The decision to omit Kernel coercion for Module-origin Actions rested on two premises:

- Calling the target's `coerce()` while the stepping loop holds Module locks risks deadlock.
- The target enforces its own envelope. R8 and RS-17 specifically say MockRadio reruns its coercion when the update applies.

The first remains valid. The second has fallen out of the implementation.

A Module's update skips `coerce_provider`. MockRadio passes the update to `Staging::set`, which checks the key, timing, stream membership and busy state, then stores the supplied value. The subsequent receive start takes that snapshot. The channel model uses its frequency and gain directly.

**Scenario.** A Reactor changes a stopped receive stream to a frequency outside its declared profile, then starts it. For example, the ideal profile declares a lower frequency bound of zero (`radio/src/channels.rs:941–945`). A negative numerical frequency has the right Kernel type. The Session route rejects it through coercion. The Module route can stage it.

The UHD receipt path uses the same staging operation (`radio-uhd/src/provider/control.rs:439–460`). I have not established what an actual device subsequently does.

**Smallest change.** Put a pure radio capability check immediately before accepting a staged value, shared by Mock and UHD. Have it refuse a value that would require unreported coercion. Preserve the lock discipline.

**Loss and cost.** Reactive components must submit values the target can actually apply. Some presently accepted Actions acquire a refusal. The Provider implementation can be repaired under existing MA-14, but settle the Kernel's guarantee and the observable refusal semantics before freezing RS-17 and KC-24.

This should be treated as a correctness defect, independently of the freeze discussion.

### K06 — A safety section can silently become information

**Q2, Q3, Q4 · Before freeze · VERIFIED**

**Evidence.** B5, M6, M12, SB-29–31, MA-35, Vision §65 invariant 42, `K/binding.rs:414–459`, `K/module_api/registry.rs:51–70`, `K/coordinator/mod.rs:468–518`, `crates/ezsdr-radio/src/lib.rs:286–309,349–368`.

B5 deliberately puts enforcement in a registered Vocabulary check so that a Provider cannot skip it. The Kernel also accepts every unregistered environment section as informational.

There are two ways to lose enforcement:

1. A profile contains `radio.rf_envelop` instead of `radio.rf_envelope`. The section is retained, but no check runs.
2. An embedding registers a Vocabulary descriptor that lists the envelope check but omits the separate `AdmissionCheckRegistry` registration. The Kernel never reconciles the declarations with the executable checks.

The shipped server does call the combined registration helper (`ezsdr-server/src/catalogue.rs:77–96`). The second problem concerns other embeddings.

**Scenario.** A laboratory profile contains an intended transmit restriction. The profile parses, the Manifest includes the misspelled section, and validation returns no violation from it. A researcher reviewing the saved profile could reasonably believe it took effect.

**Smallest change.** Make informational sections explicit, for example under `ext.*`. Refuse unknown sections in registered Vocabulary namespaces. At assembly, verify that every declared check has a registered implementation.

**Loss and cost.** Existing arbitrary metadata may need namespacing. A missing registration becomes an assembly error. This tightens accepted profile semantics, so it belongs before freeze.

### K07 — Dispatch order is an inadequate model of effective configuration

**Q2, Q3, Q4 · Before freeze · VERIFIED**

**Evidence.** KC-25–27, K3, `K/coordinator/admission.rs:233–262,313–326`, `K/coordinator/mod.rs:696–698`, `python/ezsdr/session.py:539–547,1354–1356,1454–1464`, Phase 8 note 47 §2, Phase 10 P10-1.

A dispatched update immediately overwrites the configuration map. Future updates, refused updates and applied updates all occupy the same position. The next coercion and admission checks read that map.

KC-27 explicitly acknowledges this. The issue is whether that should become permanent Kernel semantics.

**Scenario today.** A student changes RX gain while receiving. The Easy API raises `Rejected`. Reading the gain property afterward can return the refused gain.

**Scenario after timed retuning.** A researcher books frequency B at T+10, then frequency C at T+5. Both are still in the future. The configuration immediately says C. After T+10 it can still say C, although the last scheduled setting was B. A subsequent joint constraint check starts from C.

**Smallest change.** Rename the current map and API to `last_admitted`. Define it as dispatch history. Require a Provider to judge time-dependent combinations against its own staged or scheduled state. Leave actual readback as an optional Provider capability.

**Loss and cost.** The name changes in Rust and downstream interfaces. Kernel checks that assume the map represents physical state must be narrowed. There is no requirement to build a universal device-state timeline.

Adding a future readback API is possible. Changing the meaning of `effective()` and what existing admission checks judge would be considerably harder.

---

## 3. What will hurt once frozen?

### K08 — A schedule cannot select the clock it means

**Q2, Q3, Q4 · Before freeze · VERIFIED**

**Evidence.** B4, K7, SB-16, KC-16, KL-26, `K/spec.rs:726–731`, `K/coordinator/pipeline.rs:785–835`, `schemas/experiment_spec.v1.json:1295–1314`.

K7 chooses the target's stream clock or a common rate across the resource. Its upgrade path specifically says a later `SpecTime.stream` would be additive.

The schema is closed. That upgrade would change its shape.

**Scenario.** An N310 experiment has two receive streams and a transmit stream at different rates. A scheduled operation targets an output recorder. The clock names the radio. The target resolves to an output, so there is no stream identity to disambiguate the offset. The Run fails at arm.

The same problem appears for a timer on a Processor and a scheduled change addressed to a device rather than a stream.

**Smallest change.** Add an optional, resource-relative stream path to `SpecTime` now. Resolve it against the declared stream clocks at arm. Retain the existing inference when absent.

**Loss and cost.** One optional selector and resolution check. Authors of straightforward experiments lose nothing. The path must remain Vocabulary-neutral.

There is a related time-model premise worth correcting. T1 proposes a 4 Gsample/s clock under a 2 GHz root. KC-16 floors an offset to a root tick. Sample 1 and sample 0 then resolve to the same instant. SB-16 acknowledges the condition that a sample must last at least a root tick. The proposed T1 workaround does not preserve sample-addressable scheduling. At minimum, refuse an unrepresentable offset explicitly.

### K09 — Vocabulary commands lose the namespace that identifies them

**Q2, Q3 · Before freeze · VERIFIED**

**Evidence.** R3, RS-13a–14, RS-49, `K/session.rs:226–228,275–278`, `K/event.rs:1341–1355,1444–1454`, `schemas/action.v1.json:1099–1140`, `K/module_api/registry.rs:227–230`.

The open Vocabulary verb model is a sound choice. Its implementation looks up `(namespace, verb)` but dispatches only `verb: Ident`. Scheduled commands have the same unqualified representation.

**Scenario.** Two Vocabularies register `cancel`. A Provider implements commands from both. At receipt there is no way to recover which command the Session submitted. Today the capture Sink already recognizes a bare `cancel` (`ezsdr-sink-capture/src/lib.rs:286`).

**Smallest change.** Carry the namespace through `Action::Command` and `ActionTemplate::Command`, or replace the bare identifier with a qualified verb type. Refuse duplicate declarations within one Vocabulary.

**Loss and cost.** Changes command constructors and schemas. Existing Modules must match qualified names. The frozen form cannot later gain the identity field without changing the document.

There is no need for a Kernel `CancelRxSegment` variant. The existing `ActionId`, dispatch record and Vocabulary command mechanism are enough for that extension once the identity issue is settled.

### K10 — Link reachability assumes every transfer works backwards

**Q2, Q3 · Before freeze · VERIFIED**

**Evidence.** MA-28, MA-39, S6, Phase 1 D77 and D81, `K/plan/islands.rs:139–174`, `K/module_api.rs:644–660,1340–1345`, `schemas/link_descriptor.v1.json:112–135`.

The Kernel checks the selected Link's declared memory-domain pairs in both directions. D77 and D81 correctly caught missing reachability checks between Islands and on Sink feeds. The decisions assumed a memory-domain pair constitutes a symmetric connection.

**Scenario.** A GPU Processor consumes blocks through a Link implementing host-to-device upload. A capture Sink then uses that same Link version for GPU-to-host download. The second connection passes the Kernel reachability check even if the implementation only uploads.

**Smallest change.** Interpret `connects` as ordered `(producer, consumer)` pairs. A bidirectional Link declares both. Preserve direct equality of domains.

**Loss and cost.** Bidirectional implementations with unequal domains must declare two pairs. Previously admitted reverse-only configurations become invalid. The existing host Link declares host-to-host, so it is unaffected.

For GPU buffer lifetime, I would leave room for an additive in-process ownership attachment. `SampleBlock` currently retains an `Arc` for host bytes and only a numerical handle for other memory (`K/stream/block.rs:182–190`, `stream/buffer.rs:11–18`). Its private fields permit an additional ownership mechanism later.

### K11 — The recorded Session is insufficient to reproduce its execution

**Q2, Q3 · Before freeze for the promise, replay implementation can follow · VERIFIED / INFERRED**

**Evidence.** RS-15, RS-20, RS-42, Phase 3 Z10, Phase 6 overview lines 75 and 96–97, Phase 10 P10-6, NX-13, `K/coordinator/stepping.rs:493–500,545–573`, `K/session.rs:92–102,132–145`, `K/manifest.rs:94–101`, `ezsdr-server/src/lib.rs:504–513,878–891`.

Phase 6's proposed replay is essentially `advance_to(entry.time)` followed by `submit(entry.action)`. Waveform storage was considered the remaining dependency.

There are now other inputs to execution.

- `advance_to()` schedules a wake and may run a stepping round. Advances are not Session actions. NX-13 predicates reproduction on the same sequence of `until` values.
- A child Run's requested duration affects its execution. The parent's logged `RunChild` contains the two document hashes, while the server supplies duration separately.
- Module-origin Actions consume the same Action ID sequence as Session Actions. The existing `sink.cancel` embeds a previous Action ID in an ordinary integer parameter (`python/ezsdr/session.py:1252–1265`). A replay cannot blindly reuse that integer if the dispatch sequence changes.

**Scenario.** A Session contains a Reactor and queued captures. The original client advances several times between requests, then cancels one capture. A replay using only admitted entries can produce a different sequence of Module submissions and therefore different capture IDs. The cancellation can miss its intended request.

The missing inputs are **VERIFIED**. This particular replay divergence is **INFERRED** because no replay frontend exists.

**Smallest change.** Limit RS-20 to reissuing intent. Define exact replay as requiring a separate, versioned frontend trace containing drive operations, child horizons, external inputs and a mapping for action references. Require refusal when that information is unavailable.

**Loss and cost.** A Manifest alone carries a weaker reproducibility promise. A future replay frontend needs a companion file. This is considerably smaller than making every frontend interaction a new Kernel Action.

### K12 — SC-9 promises allocation freedom the production path does not provide

**Q1, Q2, Q3 · Before freeze · VERIFIED**

**Evidence.** SC-9, S4, HD-2, UR-32, `ezsdr-hostmem/src/lib.rs:23–48`, `ezsdr-radio-uhd/src/provider/rx.rs:855–890`, `ezsdr-radio-uhd/src/uhd.rs:1526–1535`.

SC-9 says that the real-time path performs no allocation and that a block is never allocated there.

The host pool allocates another slot when all existing slots are held. Every published UHD view constructs a new `Arc<SampleBlock>`. The actual UHD receive implementation allocates channel vectors and a pointer vector per call. UR-32 acknowledges part of this.

**Scenario.** A researcher planning an X410 experiment at 100 GbE sizes buffers on the assumption that steady-state publication has a fixed allocation cost and retained blocks cannot increase memory use. Neither follows from the implementation.

**Smallest change.** Retain the immutability, ownership and reuse rules. Move allocation guarantees into the specific Provider, Executor and Link performance contracts. Require the Module making such a guarantee to state its bounds and exhaustion behavior.

**Loss and cost.** Researchers lose a universal hard-real-time guarantee the platform cannot presently deliver. They gain a distinction between correctness and measured performance. No new allocator or Kernel pool is needed.

An allocation-free implementation can follow. Weakening an unconditional frozen guarantee cannot.

---

## 4. What surprises a user?

The findings above identify most of the surprises. One more concerns the most basic Processor interface.

### K13 — `host_bytes()` exposes storage beyond the samples in the block

**Q3, Q4 · Before freeze for the existing method's semantics · VERIFIED**

**Evidence.** SC-8, SC-10a, HD-2, `K/stream/block.rs:271–303`, `ezsdr-hostmem/src/lib.rs:28–46`, `ezsdr-radio-uhd/src/provider/rx.rs:157–158,855–890`.

The pool returns a slot of its full allocated size, even for a short block. Only the requested prefix is written. `new_host` records the entire allocation length, and `host_bytes()` exposes the entire slot.

**Scenario.** A new Processor author receives a short final block and iterates over the returned byte slice in complex-sample chunks. The unused tail can contain samples from a previous block. The Processor can emit a plausible but incorrect spectrum without encountering an error.

The supplied interleaving helper correctly bounds its reads by the header (`ezsdr-hostmem/src/lib.rs:125–151`). The problem is the public interface handed to new authors.

**Smallest change.** Retain the allocation internally, store the checked payload length at construction, and return exactly the payload from `host_bytes()`. Keep capacity as a separate concept if a producer needs it.

**Loss and cost.** Consumers that inspect unused capacity through this method lose that ability. No sample copy is necessary. Changing the existing slice's length later would silently change consumer behavior.

### Following the three users

| User | First significant surprise | Consequence |
|---|---|---|
| Student running loopback | A refused setting can still appear in the gain or frequency getter, K07. A misspelled safety section is informational, K06. | The student can record the wrong setting or misunderstand what validation enforced. |
| Researcher running timed multi-channel experiments | Equivalent-looking bounds select different rates, K04. Mixed-rate scheduled captures fail at arm, K08. Future updates contaminate current configuration, K07. | Experiments that appear equivalent differ in timing, or fail after considerable setup. |
| Radio or Processor author | A reactive setting follows a different capability path, K05. A transfer appears reversible, K10. A byte slice includes stale capacity, K13. | A Module can pass structural admission and still produce incorrect behavior. |

## Concrete future checks

| Future | Judgment |
|---|---|
| B210 | Keep shared-LO and combined channel restrictions in the radio description and its whole-request `coerce`. K05 and K07 must be settled for reactive changes. |
| N310 | The resource tree and Provider-owned coherence are appropriate. Mixed-rate schedule selection is a Kernel problem, K08. |
| X410 at 100 GbE | The current radio performance envelope uses `i64` bytes per second, which accommodates the nominal 12.5 billion B/s. The one-link calculation and device profiles belong to the radio Vocabulary. K12 is the misleading Kernel guarantee. |
| Unknown, probe-described radio | **Can follow.** A namespaced environment document can carry structured probe ranges. A Module can use those to construct capabilities and reject unsupported combinations in `coerce`. No new Kernel radio family enum or general expression evaluator is necessary. |
| Cancel one future receive segment | **Can follow.** Preserve the originating Action ID in the radio booking. Add a qualified Vocabulary command carrying that reference, following the existing capture cancellation approach. Mock currently records its own arrival sequence, so the radio implementation needs an association with the dispatch ID. |
| Timed frequency change during streaming | The `at` field exists. Today's radio staging rejects a timed value (`staging.rs:2510–2517`). The radio feature can follow, provided K05 and K07 are settled. |
| GPU Processor | Keep execution ABI and memory kinds outside Core. Fix directed reachability now, K10. |
| Recorded Session replay | Reissuing actions is feasible. Reproducing execution requires more evidence, K11. |

These are architectural assessments against the repository's contracts. I did not establish actual B210, N310 or X410 hardware behavior.

---

## The three I would do first

1. **K05 — Restore reactive capability enforcement.** It contradicts an explicit decision premise and can already make a simulated experiment invalid.
2. **K06 — Make intended admission checks difficult to omit.** A successful validation must mean something dependable to a laboratory user.
3. **K08 — Add explicit stream-clock selection.** The limitation is already documented, the failure is concrete, and the proposed future additive remedy is unavailable under OV-12.

For reducing maintenance burden, I would take K01, K02 and K03 together as a separate deletion pass.

## What I examined and would keep

- **Integer, domain-tagged time and rational conversion.** Checked arithmetic and Euclidean division correctly expose inexactness, including for negative ticks. `K/time/point.rs:331–356`.
- **Forward rounding of inexact burst targets**, with the requested target retained. `K/stream/burst.rs:32–45`.
- **The shared burst tracker.** Mock, UHD host transmission and UHD Replay all use it. S11 has acquired real consumers and remains justified.
- **Per-channel validity and discontinuity records.** The complexity serves real experimental correctness. The Python capture check also refuses to flatten a discontinuous recording into one misleading array. `K/stream/continuity.rs:196–213,270–284`, `python/ezsdr/session.py:418–438`.
- **Whole-request Provider coercion.** Joint constraints can be judged without teaching the Kernel radio-specific interactions. `K/plan/matching.rs:114–126`, `ezsdr-radio/src/channels.rs:700–732`.
- **Separation of intent, binding, and Provider-declared coherence.** I found no reason to move board models, RFNoC details, transport optimization or device probing into Core.
- **The distinct control-path and real-time Action models**, including explicit dispatch IDs. The namespace loss is fixable without abandoning the model.

## Coverage and limits

I reviewed Vision §65, the decision tables and relevant normative sections of specs 01–06, OV-12/12a, the corresponding Kernel implementation and selected committed schemas. I examined Phase 1's decision log, relevant decisions across Phases 2–8 and 10, and connected step material including Phase 8 note 47 and Phase 10's design decisions. I followed the relevant paths into MockRadio, radio staging, UHD, native execution, capture, host memory, the server and Python.

I did **not** read every line of every schema, the complete historical review transcripts, every mutation row or the complete test suite. I did not perform a concurrency proof, a numerical proof of every time conversion, or a hardware qualification. I excluded all three requested summary files.

The most valuable thing to freeze here is a small set of dependable semantics. The existing architecture is close enough that I would spend the remaining pre-release effort removing unsupported promises and resolving these specific contract failures, without starting another general redesign.