# Ez-SDR v4.0 Kernel freeze review

**NOT READY.** I found six blockers and four faults that can be repaired after the freeze without changing the public contract.

This was a read-only review. I started no builds, ran no tests and changed no files. **VERIFIED** below means I followed the implementation and the applicable rules. It does not imply an executed reproduction.

Source paths below are relative to `crates/ezsdr-kernel/src/` unless otherwise indicated.

## Blockers

### FR-01 — A valid floating-point value gets the wrong canonical hash

**Class 1 · Blocker · VERIFIED**

**Evidence** — OV-15, OV-15a, OV-16, RS-45, RS-46. `design/00-documents-and-crates.md:55–57`, `hash.rs:60–67,199–244`, `manifest.rs:216–218,244–248,527–538`.

1. Supply an ExperimentSpec with an opaque extension containing the exactly representable binary64 value `1125899906842624.25` (2⁵⁰ + ¼).
2. Its two equally close shortest decimal representations end in `.2` and `.3`. ECMAScript chooses `.2`.
3. The Kernel obtains its digits from Rust’s `format!("{:e}", x.abs())`. The shortest-format implementation rounds this tie upward, yielding `.3`. The subsequent decimal-point rearrangement preserves that choice.
4. An independent implementation of OV-15 therefore computes a different Spec hash. The discrepancy propagates to Manifest hashes and references to child Runs.

I checked the local Rust formatter’s shortest-conversion path through `core/fmt/float.rs:149–150`, `flt2dec/strategy/grisu.rs:433–466` and `dragon.rs:247`. The example is below 2⁵³ and is nonintegral. OV-15a’s accepted large-integer discrepancy does not cover it.

**Smallest repair and impact** — Use an ECMAScript-compatible shortest-digit formatter for floating-point values, retaining the exact integer path. Pin this tie and its negative counterpart. Affected existing document hashes change. That makes this a pre-freeze repair, especially given OV-12b’s promise to preserve older documents’ hashes.

### FR-02 — The JSON reader accepts a shape the committed contract forbids

**Class 1 · Blocker · VERIFIED**

**Evidence** — OV-10, SB-9, SB-15. `schemas/experiment_spec.v1.json:919–940,1137–1144`, `spec.rs:795–805,858–889,1056–1059`, `time/domain.rs:235–252`.

1. Submit this document to `ExperimentSpec::from_json`:

   ```json
   {"version":1,"graph":[{},[]]}
   ```

2. The version and top-level checks pass.
3. `SpecGraph` derives `Deserialize`. Serde supplies a positional sequence visitor for this struct, and `serde_json::Value` dispatches arrays to that visitor.
4. The empty object becomes `components`, and the empty list becomes `links`. The resulting Spec is indistinguishable from a correctly written empty graph.

The committed schema requires `graph` to be an object. `deny_unknown_fields` does not disable positional struct decoding. I checked the pinned dependencies’ implementations in `serde_derive-1.0.229/src/de/struct_.rs:70–95,140–147` and `serde_json-1.0.151/src/value/de.rs:482–496`.

This mechanism extends beyond `SpecGraph`. The Kernel already uses an object-only reader for a clock structure, which demonstrates the distinction.

**Smallest repair and impact** — Enforce object-only decoding for named JSON structures at the document boundaries, including nested structures. Preserve genuinely positional types and opaque content. This rejects previously accepted, schema-invalid input. Establish the actual accepted v1 language before promising to preserve it under OV-12b.

### FR-03 — A hot-event decoder can defeat the cleanup deadline

**Class 1 · Blocker · VERIFIED**

**Evidence** — RS-6, RS-8a, RS-11a, RS-32d, KC-44. `policy.rs:56–61,129–141`, `coordinator/pipeline.rs:613`, `event.rs:929–947,1000–1009`, `coordinator/stepping.rs:260–285`, `coordinator/ending.rs:145–153,405–409,467–470`, `run/cleanup.rs:90–102`.

1. Register a Vocabulary event kind and its hot decoder. The decoder waits on a resource that does not become available.
2. A Provider emits one such event during `cleanup`, while its event handle remains valid under MA-5a.
3. Cleanup step 6 takes the `delivered` lock and both collector queue locks. It invokes the supplied decoder while holding them.
4. After five seconds the cleanup driver abandons step 6 and continues.
5. Manifest assembly calls `stepping::seal` again. Its first inspection of the delivery bound waits for the abandoned worker’s `delivered` lock. There is no deadline on this acquisition.

The Run can reach `CleanedUp` internally and still never return its Manifest. KC-44 expressly requires assembly to take no lock that a call into supplied code can hold.

**Smallest repair and impact** — Separate the raw event cut from supplied decoding. Preserve raw bodies and their accounting in coordinator-owned state, release the queue and delivery locks before calling external decoders, and provide a bounded fallback to the existing `undecoded` representation when decoding cannot finish. Preserve the one-cut and reaction-order guarantees.

This changes internal synchronization and failure behavior. No public document shape needs to change.

### FR-04 — A decoder panic loses already-counted event bodies

**Class 1 · Blocker · VERIFIED**

**Evidence** — RS-32d, RS-33, RS-35, KC-31. `event.rs:885–895,920–951,1000–1009,1090–1115`, `coordinator/stepping.rs:233–242,272–285`, `coordinator/ending.rs:145–153`, `run/cleanup.rs:93–102`.

1. A Provider emits a registered hot event during cleanup. The collector increments its counter and queues the body successfully.
2. The final cut removes the ring records, drop deltas and control queue contents.
3. The registered decoder panics while `tag` is converting the first record. The local vectors unwind before the delivery bound admits any bodies.
4. The cleanup driver records the worker’s panic. Manifest assembly recovers the poisoned locks and retries the cut.
5. The queues are empty. The original counter still reads one, with zero delivered, zero dropped and zero omitted.

This violates RS-35’s accounting identity. Other bodies taken in the same batch can disappear too, including a control-path event whose Policy reaction should have been recorded.

**Smallest repair and impact** — Contain each supplied decoder independently and convert a panic to the existing raw-byte fallback. Retain the original batch until delivery decisions are committed. This can be implemented alongside FR-03, but catching panics alone does not fix that hang.

No schema change is needed.

### FR-05 — A runtime admission-check panic escapes after arming

**Class 1 · Blocker · VERIFIED**

**Evidence** — KC-1, KC-17, KC-24 step 12, SB-29–SB-31, RS-3, RS-6. `binding.rs:474–490`, `session/admission.rs:65–75`, `coordinator/admission.rs:232`, `coordinator/pipeline.rs:293,325,359–368,718,741–767,921–942`, `coordinator/mod.rs:631–637,779–785`.

1. Register a pure admission check for an environment section, active at `CheckStage::Runtime`. Its implementation panics on one proposed value.
2. Start a Simulation Spec Run with a valid timed update carrying that value.
3. Validation, planning, preparation and arming succeed. The Run reaches `Armed`.
4. Schedule admission calls `admit_asked`, which invokes `AdmissionCheckRegistry::run` directly. The panic escapes the coordinator.
5. `start_parsed` never reaches `settle`. The Simulation handle’s destructor performs no cleanup. The caller receives neither a failed Run handle nor its Manifest.

The earlier stages have explicit panic containment. The runtime invocation of the same registration mechanism does not. A Session submission can also unwind through this path.

**Smallest repair and impact** — Contain registered-check callbacks at their invocation boundary, including the registration metadata callbacks used during live admission and child admission. Fail closed with a violation. Schedule admission can then use its existing `Failed { arm }` path, and a Session can log its rejection.

This changes the outcome of faulty plugins from an escaping panic to a recorded refusal. It requires no new public type.

### FR-06 — An ended SampleClock can remain eligible for transmit admission

**Class 1 · Blocker · VERIFIED**

**Evidence** — TM-12, TM-13a, TM-13c, TM-13d, KC-24 step 7. `time/domain.rs:336–340,461–472,477–491,554–570`, `coordinator/state.rs:522–526`, `coordinator/admission.rs:155–164`, `coordinator/ending.rs:177`.

1. A Provider declares a SampleClock. Its threads know the allocated domain ID.
2. Thread A calls `register_sample_clock`. `register_record` inserts the derived domain using `register`, which releases the registry’s write lock.
3. Before A inserts the corresponding `SampleClockRecord`, thread B observes `is_registered(id)` and calls `end(id, at)`.
4. `end` succeeds. It sets the domain’s `ended_at`, but finds no record position to update.
5. A resumes and inserts the record with `ended_at: None`.
6. `running_clock` searches the records alone. It can select this ended clock for a subsequent burst. The Manifest can also disagree with itself about when the clock ended.

This interleaving uses the public shared registry and successful operations throughout.

**Smallest repair and impact** — Publish the derived domain, nominal rate, record and record position under one write lock. Obtain the Manifest’s domain and SampleClock lists from one registry snapshot as well.

No signature or schema change is needed. The repair eliminates an observable intermediate state and prevents false clock records and admission against a retired domain.

## Faults that can wait

### FR-07 — A rejected Session submission skips the required round and settlement

**Class 1 · Later · VERIFIED**

**Evidence** — KC-28 step 6, KC-36, KC-38. `design/06-kernel-coordinator.md:370–376,423–424`, `coordinator/mod.rs:704–709,753–773`, `coordinator/pipeline.rs:1058–1060,1093–1110,1154–1157,1174–1183`.

1. Start a Session and invoke its `disconnect_signal`.
2. Submit a Vocabulary verb that no loaded Vocabulary declares.
3. Compilation rejects it. The helper appends the rejected entry and returns immediately.
4. The Session remains in `Running` with an outstanding end request. The round and cleanup KC-28 requires before returning have not happened.

The same early return occurs for several other rejection paths, including rejection after admission checks.

**Smallest repair and impact** — Give accepted and rejected Session entries a shared post-log round and settlement path, releasing admission locks first. Preserve the returned rejection and its sequence number.

This can wait because the existing contract already specifies the required behavior. The repair changes when pending events and end requests become visible, without changing the entry shape or the admission decision.

### FR-08 — A discontinuity that also ends the new burst has no working lateness path

**Class 1 · Later · VERIFIED**

**Evidence** — SC-24, SC-24a, SC-28, SC-29a. `design/02-stream-contract.md:254–268`, `stream/burst.rs:308–316,345–356,361–389`, `crates/ezsdr-kernel/tests/stream_contract.rs:771–810`.

1. Open a burst at tick 1000 with 100 samples.
2. Supply a block at tick 1300 carrying `END_OF_BURST` without `START_OF_BURST`.
3. The tracker closes the first burst and immediately opens and closes the second. It correctly returns both records and enters `Idle`.
4. The Provider evaluates the new burst’s late policy and obtains `SendAsap` with seven ticks of lateness.
5. SC-29a directs it to call `set_late`. That method finds no open burst and does nothing. The returned `then_ended` record still has `late_by: None`. Passing a `BurstOpen` with the block would have been refused.

**Smallest repair and impact** — Specify that the Provider applies the late outcome to `then_ended` when the new burst has already closed, and provide a shared helper for applying that outcome to a returned record.

The record already has a public `late_by` field. No change to the frozen `BurstStep` variant, the `on_block` signature or the schema is required. Existing Providers need to adopt the completed-record path.

### FR-09 — Relation conversion can exceed its own uncertainty bound

**Class 1 · Later · VERIFIED**

**Evidence** — TM-8, TM-14. `design/01-time-model.md:179–191`, `time/relation.rs:84–128,195–216`.

1. Use two roots of equal rate. Set the measurement instant and offset to zero, drift to exactly `0.5`, and both uncertainty inputs to zero. Use an unbounded validity window.
2. Convert source tick `2⁵⁶ + 6`. The nominal rescale is exact.
3. TM-14 requires a drift correction of `2⁵⁵ + 3`.
4. Casting the elapsed tick count to `f64` first rounds it to `2⁵⁶`. The implementation consequently computes `2⁵⁵`.
5. The returned nominal instant is three ticks early, while its reported uncertainty is one tick.

The constructor permits every value in this example. The same premature conversion also affects the ceiling calculation for drift uncertainty.

**Smallest repair and impact** — Multiply the integer tick magnitude by the binary64 significand using checked wide integer arithmetic, then apply the exponent and the required rounding. Retain overflow detection.

This can wait because it corrects arithmetic within TM-14’s existing meaning. It changes computed results for affected inputs, without requiring a new domain type, relation field or document version.

### FR-10 — The matcher treats an inverted capability range as overlapping

**Class 1 · Later · VERIFIED**

**Evidence** — SB-6, SB-7, SB-34. `design/03-spec-and-binding.md:158,163,301`, `binding.rs:239–242,292–309`, `plan/matching.rs:25–33,74–92`.

1. A Provider declares an integer capability with inclusive bounds `[8, 2]`.
2. A Spec asks for the range `[0, 10]`.
3. The matcher checks `2 ≥ 0`, `8 ≤ 10`, and `0 ≤ 10`. All three succeed.
4. It returns true because it never checks `8 ≤ 2`. The node can be preferred as a direct match despite having an empty capability range.

SB-6 explicitly says bounds in the wrong order hold nothing.

**Smallest repair and impact** — Check the capability bounds’ own ordering in the range-versus-range branch, using the existing comparator and preserving kind errors.

This can wait as a local correction to a specified predicate. It changes the result for malformed capabilities and requires no new public representation.

### FR-11 — The Rust surface guard misses a source-breaking field-type change

**Class 3 · Later · VERIFIED**

**Evidence** — OV-12c, OV-23, SC-7. `design/00-documents-and-crates.md:47,78`, `stream/buffer.rs:10–17`, `schema.rs:14–16`, `crates/ezsdr-kernel/tests/kernel_surface.rs:1166–1207,1222–1241`, `crates/ezsdr-kernel/tests/kernel_surface_shapes.txt:448`.

1. An external memory-domain implementation constructs a `BufferRef` with a `u64` handle obtained from its pool.
2. A later Kernel change widens `BufferRef.handle` to `u128`, retaining its name, visibility and position.
3. The frozen shape remains exactly `stream::buffer::BufferRef = {memory_domain handle len_bytes}`. The allow-list entry also remains unchanged.
4. `BufferRef` has no JSON schema. The schema checks cannot detect this change.
5. The external implementation no longer compiles. Rust does not implicitly widen the variable in its struct literal.

The guard records names and tuple arity, so this is a deterministic blind spot. The example requires no change to the field’s conceptual purpose under SC-7.

**Smallest repair and impact** — Record public field and variant payload types in the frozen surface baseline, including the payloads of tuple forms. Make an incompatible type change produce a major-change diagnostic.

This can wait until before the first minor release if the v4.0 source baseline is retained. It changes the guard and its reference file only. The current `BufferRef` API can remain intact.

## Verdict

**NOT READY — FR-01 through FR-06 are blockers.**

FR-01 and FR-02 affect what users can independently hash and exchange as v1 documents. FR-03 through FR-06 affect the ability to finish a Run, account for what happened and admit operations against live resources. I would repair these before establishing the v4.0 baseline.

### What I checked and found sound

- **Concurrent admission and dispatch.** The start batch, Session submissions, Module submissions and dispatch freeze share the admission exclusion. The start batch reserves its IDs together and records an undispatched remainder.
- **Late and repeated answers.** The configuration fold uses the owning instance and its finished count. The delivery bound spares the first answer per eligible Action and resolved kind index. Repeated answers return to ordinary accounting.
- **Ordinary event saturation.** Ring drops, omitted bodies and the end-causing body have distinct handling. The normal drain preserves the escalation of a dropped stopping event.
- **Module lifecycle failures.** The ordinary Provider, Executor and Sink call paths contain panics, attribute step failures and continue cleanup after failed or timed-out steps. The decoder and admission-check exceptions are identified above.
- **Child Runs.** The ordinary admitted path checks binding descriptions and protected runtime sections, inherits the parent’s checks and host clock, and records the finished child’s Manifest hash.
- **Document handling.** The four versioned envelope readers check the document version before typed interpretation. The schema guard compares committed files in both directions, and its frozen-update path distinguishes annotation changes from structural changes.
- **Stream construction.** Block shape, payload size, validity-mask derivation and the principal discontinuity transitions are enforced in the shared implementations.

### Review coverage and limits

I read all 55 Rust source files under `crates/ezsdr-kernel/src`, the applicable rules in `design/00` through `design/06`, the relevant committed schema definitions, freeze and surface guards, selected tests, and the relevant accepted limitations. I also checked the local Serde and Rust formatting implementations for FR-01 and FR-02.

I did not read every integration test, every generated schema line, the complete Provider implementations, the entire Vision and historical plan archive, or the Python and server implementations. I did not verify hardware behavior, execute concurrency interleavings, regenerate schemas or run the gate. All findings are static code and contract review results.