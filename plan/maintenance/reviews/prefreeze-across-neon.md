# Pre-Freeze Cross-Layer Review (Across Kernel, Vocabulary, Modules, Server & Python)

Findings are ordered **most valuable first** across all four questions (**Q1** simplify/remove, **Q2** stale/incomplete decisions, **Q3** freeze hazards tested against the 6 concrete futures, **Q4** surprises for student / timed-experiment researcher / radio-or-Processor author).

---

### `X-01` — `OV-12` + `deny_unknown_fields` makes every promised "additive" field a breaking `v2` major
- **Questions:** Q3, Q2
- **Timing:** **Before the freeze** — once `FROZEN = true` and `v1` schemas lock, loosening `OV-12` or `additionalProperties: false` is itself a schema-governance change.
- **Evidence:** [00-documents-and-crates.md](../../../design/00-documents-and-crates.md#L25-L26) (`OV-12`, `OV-12a`), [schema.rs](../../../crates/ezsdr-kernel/src/schema.rs#L141) (`drift`), [schema.rs](../../../crates/ezsdr-kernel/src/schema.rs#L158) (`strip_annotations`), [freeze.rs](../../../crates/ezsdr-kernel/src/schema/freeze.rs#L9) (`FROZEN`, `check_committed` at [L18](../../../crates/ezsdr-kernel/src/schema/freeze.rs#L18)), [module_api.rs](../../../crates/ezsdr-kernel/src/module_api.rs#L352) (`ComponentRequires`), `schemas/{manifest,binding_profile,experiment_spec,component_descriptor}.v1.json` (`"additionalProperties": false`). Contradicts decisions `M11` ([05-module-api.md](../../../design/05-module-api.md)), `R6` ([04-run-and-session.md](../../../design/04-run-and-session.md)), `K7` ([06-kernel-coordinator.md](../../../design/06-kernel-coordinator.md)).
- **Stale/incomplete decision (Q2):** Multiple specs defend deferring fields as "additive later" — e.g. `K7` ("`SpecTime.stream` field would be additive"), `M11` ("Two typed fields ... A third requirement is an additive field", even though `ComponentRequires` today has only 1 field), `R6` ("`(source, kind)` key is additive"). Yet `OV-12` and `schema::drift` treat **any** JSON Schema shape change (including an optional `#[serde(default)]` field) as a new major (`*.v2.json`), and every Kernel struct uses `#[serde(deny_unknown_fields)]` (`additionalProperties: false`), so an existing v4.0 reader refuses any v4.1 Manifest or Descriptor carrying a new optional field. Missing option: distinguish **strict user inputs** from **additive-extensible outputs/descriptors**, and define backwards-compatible minor schema growth in `OV-12` + `schema::drift`.
- **Concrete scenario:** In v4.1 you add an optional `SpecTime.stream` (per `K7`) or `ExecutorDescriptor.deterministic` or `Manifest.memory_domains`. `schema_freeze` fails until you mint `*.v2.json`; every v4.0 frontend replaying a v4.1 Manifest fails deserialization on unknown fields; `SB-47` refuses old/new version mismatches.
- **Smallest change:** Before flipping `FROZEN = true`, define additive minor schema evolution in `OV-12` and `schema::drift` (adding optional defaulted fields or new variants to non-exhaustive tagged unions does not bump `v1 -> v2`), and drop `deny_unknown_fields` on output/descriptor documents (`Manifest`, `*Descriptor`) while keeping strict validation on user-authored inputs (`ExperimentSpec`, `BindingProfile`) or documenting unknown-field ignoring rules.
- **Cost / what it breaks:** Slightly more care in `schema::drift` (checking subtype/backwards-compat instead of exact JSON equality) and accepting that older v4.0 tools ignore newer optional Manifest fields rather than rejecting them.
- **Confidence:** `VERIFIED`

---

### `X-02` — `SampleBlock`, `BufferRef`, `MemoryDomainId`, and `domains_connect` cannot support a GPU Processor
- **Questions:** Q3 (GPU Processor future), Q2 (`S5`, `S6`, `K2`)
- **Timing:** **Before the freeze** — `MemoryDomainId { node, local: u32 }` freezes in 7+ `v1` schemas (`binding_profile`, `island_decl`, `executor_descriptor`, `sink_descriptor`, `link_descriptor`, `resource`, `manifest`); `Manifest` has no memory-domain table; tightening `domains_connect` is breaking after freeze (`OV-12a`).
- **Evidence:** Vision invariant 34 ([11-boundaries-invariants-and-roadmap.md](../../../design/vision/11-boundaries-invariants-and-roadmap.md)), `SC-6`..`SC-9` & `S5`/`S6` ([02-stream-contract.md](../../../design/02-stream-contract.md)), `K2` ([06-kernel-coordinator.md](../../../design/06-kernel-coordinator.md)), [buffer.rs](../../../crates/ezsdr-kernel/src/stream/buffer.rs#L11) (`BufferRef`), [block.rs](../../../crates/ezsdr-kernel/src/stream/block.rs#L182) & [block.rs](../../../crates/ezsdr-kernel/src/stream/block.rs#L292) (`SampleBlock`), [id.rs](../../../crates/ezsdr-kernel/src/id.rs#L95) (`MemoryDomainId`), [islands.rs](../../../crates/ezsdr-kernel/src/plan/islands.rs#L172) (`domains_connect`), [ezsdr-hostmem/src/lib.rs](../../../crates/ezsdr-hostmem/src/lib.rs#L11), [ezsdr-link-host/src/lib.rs](../../../crates/ezsdr-link-host/src/lib.rs#L33), [ezsdr-exec-native/src/lib.rs](../../../crates/ezsdr-exec-native/src/lib.rs#L63).
- **Stale/incomplete decision (Q2):** `S5`/`S6` promised Kernel refcounts `SampleBlock` across *any* `MemoryDomain` (Vision inv. 34). In reality, `SampleBlock` only holds `host: Option<HostBytes>` — for non-host domains it stores a bare `handle: u64` with **zero drop hook**, so a GPU pool cannot know when the last fan-out `BlockRef` drops. Meanwhile every crate hardcodes `MemoryDomainId::local(0)` with no central allocator, no kind/device metadata, and no Manifest table — two modules (e.g. CUDA device 0 and ROCm/DMA pool) will collide on `local: 1`. Worse, `domains_connect` at [islands.rs](../../../crates/ezsdr-kernel/src/plan/islands.rs#L172) short-circuits `if producer == consumer { return true; }` **before** checking `LinkDescriptor.connects`, so a host-only `Link` silently accepts a `(gpu, gpu)` edge!
- **Concrete scenario:** A researcher adds a CUDA Processor on GPU 0 fed by a host-to-GPU link and fanning out to a GPU-side Sink and a second GPU Processor. (1) Nothing recycles GPU memory when the second consumer drops its `BlockRef`, causing VRAM leaks or use-after-free. (2) `compile()` assigns the host `ezsdr-link-host` to the `(gpu, gpu)` edge because `producer == consumer` bypassed `connects`, crashing at runtime when the link dereferences a device pointer. (3) The Manifest records `local: 1` with no record of what device/kind `1` meant.
- **Smallest change:** (a) Add `guard: Option<Arc<dyn Any + Send + Sync>>` (or a small `Drop` token) to `SampleBlock` for non-host memory so pool leases tie directly to `BlockRef` refcount; (b) give `MemoryDomainId` a namespaced or typed identity (e.g. `node + kind/name` or a `MemoryDomainDecl` table in `Manifest` analogous to `ClockDomain`); (c) remove the `producer == consumer` bypass in `domains_connect` so `LinkDescriptor.connects` must explicitly include `(d, d)`.
- **Cost / what it breaks:** One `Option<Arc<...>>` word on `SampleBlock` (zero allocation on host path); minor schema update to `MemoryDomainId`/`Manifest` before freeze; existing `LinkDescriptor`s already list `(host, host)` explicitly.
- **Confidence:** `VERIFIED`

---

### `X-03` — `shared.configuration` (`effective`) mutates at dispatch without Provider feedback or effective time
- **Questions:** Q3 (timed frequency change future), Q4 (student + timed-experiment researcher)
- **Timing:** **Before the freeze** — `KC-27` freezes dispatch-time mutation without Provider applied/refused feedback; changing `effective()`, `coerce`, and `RfEnvelopeCheck` semantics after freeze breaks accepted Runs (`OV-12a`), and adding a Kernel action-outcome hook touches `PrepareContext` / `MA-46`.
- **Evidence:** [admission.rs](../../../crates/ezsdr-kernel/src/coordinator/admission.rs#L42), [L203](../../../crates/ezsdr-kernel/src/coordinator/admission.rs#L203), [L226](../../../crates/ezsdr-kernel/src/coordinator/admission.rs#L226), [L320](../../../crates/ezsdr-kernel/src/coordinator/admission.rs#L320), `KC-27` ([06-kernel-coordinator.md](../../../design/06-kernel-coordinator.md)), [ezsdr-server/src/lib.rs](../../../crates/ezsdr-server/src/lib.rs#L747) (`refused()` filters only `radio.COMMAND_REJECTED`), [session.py](../../../python/ezsdr/session.py#L524-L540), [KNOWN_LIMITATIONS.md](../../../KNOWN_LIMITATIONS.md) (`KL-23`, `KL-35`).
- **Concrete scenario:**
  1. **Student loopback (wrong state + broken safety check):** While RX/TX is streaming, the student sets `sdr.tx_channels[0].frequency = 2.4e9`. Kernel admission passes, `dispatch_with` immediately overwrites `shared.configuration` to `2.4e9`, then the Provider rejects it (busy / out of LO lock) via `radio.COMMAND_REJECTED`. Python raises `Rejected`, **but `sdr.tx_channels[0].frequency` now reports `2.4e9`** while the hardware is still at `915e6` — and subsequent `RfEnvelopeCheck` / `coerce` calls evaluate TX power against the phantom `2.4e9` frequency!
  2. **Timed frequency change:** A researcher schedules a frequency hop at `t + 10 s`. `shared.configuration` flips at `t`, making getters, `coerce`, and `RfEnvelopeCheck` lie for the next 10 s (and permanently if UHD reports the timed command late).
- **Smallest change:** Add a Kernel-level action-outcome feedback path (e.g. `ActionOutcome::Applied / Refused` on `PrepareContext`, replacing the server's radio-only `radio.COMMAND_REJECTED` sniff) and split `applied` vs `pending(at)` configuration in `admission.rs` so synchronous refusals roll back and timed updates evaluate against configuration projected at `at`.
- **Cost / what it breaks:** Providers/components must report applied/refused outcomes (or default to applied for synchronous untimed ops); adds a small pending-update queue keyed by `at` in `admission.rs`.
- **Confidence:** `VERIFIED`

---

### `X-04` — Hot-path events leak raw byte arrays into frozen JSON `Manifest` and `sdr.events()`
- **Questions:** Q3 (Session replay future), Q1 (simplify/remove 3 schemas + dual format), Q2 (`R8`)
- **Timing:** **Before the freeze** — `RS-32b`/`RS-32c` and 3 `*_hot_payload.v1.json` schemas freeze this dual representation into `manifest.v1.json`.
- **Evidence:** [event.rs](../../../crates/ezsdr-kernel/src/event.rs#L941) (`EventCollector::tag` serializes `r.payload` as `serde_json::Value::Array` of integers `[0, 128, 37, ...]`), `RS-32a` (withdrawn), `RS-32b`, `RS-32c`, `R8` ([04-run-and-session.md](../../../design/04-run-and-session.md)), `schemas/{processor_deadline_miss,component_action_refused}_hot_payload.v1.json`, `schemas/radio/rx_overflow_hot_payload.v1.json`, [KNOWN_LIMITATIONS.md](../../../KNOWN_LIMITATIONS.md) (`KL-53`).
- **Stale/incomplete decision (Q2):** `R8` withdrew `RS-32a` to keep hot-path ring writes allocation-free. That premise holds for the *ring*, **not** for JSON serialization: `EventCollector::tag` already runs on the control path and allocates `serde_json::Value`! Missing option: register a control-path decoder `Fn(&[u8]) -> serde_json::Value` alongside `EventKindDecl` so the ring stays fixed-byte / zero-alloc while `Manifest.events.delivered` and `sdr.events()` always emit one canonical JSON object per `EventKind`.
- **Concrete scenario:** A researcher or replay frontend parses `Manifest.events.delivered` for `radio.RX_OVERFLOW` or `ezsdr.PROCESSOR_DEADLINE_MISS`. Instead of `{"channel": 0, ...}` (the normal payload schema), it gets `[1, 0, 0, 0, ...]` — a raw little-endian byte list requiring hand-rolled binary unpacking in Python/JS for every hot event kind forever.
- **Smallest change:** Add an optional `decode_hot: Option<fn(&[u8]) -> serde_json::Value>` to `EventKindDecl` (invoked in `EventCollector::tag`), delete the 3 `*_hot_payload.v1.json` schemas, and drop the dual-format special case in `RS-32b`/`RS-32c`.
- **Cost / what it breaks:** Users lose nothing (only gain uniform JSON); internal event registrations add ~10 lines of decode function per hot event kind.
- **Confidence:** `VERIFIED`

---

### `X-05` — `Binding.selector` is capped at 1-level `Value`, forcing string DSLs and blocking probed unknown radios
- **Questions:** Q3 (unknown probed radio future), Q2 (`SB-4` / `B`-series)
- **Timing:** **Before the freeze** — `binding_profile.v1.json` freezes `selector` to `BTreeMap<Ident, Value>` where `Value` cannot nest maps or lists of maps.
- **Evidence:** [binding.rs](../../../crates/ezsdr-kernel/src/binding.rs#L44) (`pub selector: BTreeMap<Ident, Value>`), `SB-4` ([spec.rs](../../../crates/ezsdr-kernel/src/spec.rs#L186-L195)), [channels.rs](../../../crates/ezsdr-radio/src/channels.rs#L285-L330) (parses `"0:A:ubx:0#loop-rx"`), [validation.rs](../../../crates/ezsdr-kernel/src/plan/validation.rs#L444) (`binding_description`), `schemas/binding_profile.v1.json`.
- **Stale/incomplete decision (Q2):** Restricting `Value` to 1-level scalars/homogeneous lists prevented deeply nested specs in `ExperimentSpec.parameters`, which makes sense for simple parameter keys. Applying the same type to `Binding.selector` already forced `ezsdr-radio` to invent a custom colon-and-hash micro-syntax (`"0:A:ubx:0#loop-rx"`) inside strings. For an unknown radio whose probe writes per-channel frequency/gain/rate ranges into the profile, `selector` cannot hold a structured table of channels — pushing it into `environment` splits one binding's definition across two unrelated fields and detaches it from `binding_description` identity.
- **Concrete scenario:** A researcher runs `ezsdr probe` on a LimeSDR or PlutoSDR. The probe wants to write `{ "channels": [{ "id": "rx0", "freq_hz": [70e6, 6e9], "gain_db": [0, 73], "rates_hz": [...] }] }` into the radio's `Binding.selector`. Schema validation rejects nested objects/arrays; the author either invents an ugly unvalidated string-encoded DSL or dumps hardware identity into `environment` (which is meant for channel/faults/RF safety).
- **Smallest change:** Change `Binding.selector` from `BTreeMap<Ident, Value>` to `BTreeMap<Ident, serde_json::Value>` (subject to `OV-15` canonical hashing / integer profile, just like `environment` and `extensions`).
- **Cost / what it breaks:** Slightly wider JSON Schema for `binding_profile.v1.json` `selector` values; existing flat profiles remain 100% valid.
- **Confidence:** `VERIFIED`

---

### `X-06` — Cancelling a booked receive segment by `start()`'s tag breaks across 3 seams
- **Questions:** Q3 (cancelling booked RX segment future), Q4 (timed-experiment researcher + Processor author)
- **Timing:** **Before the freeze** for Kernel seams (`CompileRule`, `ActionId` range, action-param typing); **Can follow** for `ezsdr-exec-native`.
- **Evidence:** [event.rs](../../../crates/ezsdr-kernel/src/event.rs#L1224) (`ActionId(pub u64)`), [spec.rs](../../../crates/ezsdr-kernel/src/spec.rs#L170) (`Scalar::Int(i64)`), [ezsdr-sink-capture/src/lib.rs](../../../crates/ezsdr-sink-capture/src/lib.rs#L300) (`cancel` checks `untimed || at.is_none()` and reads `Scalar::Int`), [session.rs](../../../crates/ezsdr-kernel/src/session.rs#L236) & [L275](../../../crates/ezsdr-kernel/src/session.rs#L275) (`session::compile` fabricates an `"asap"` `ezsdr.action.at` coercion on **every** `at: None` Vocabulary verb, including `CompileRule::Command`), [ezsdr-exec-native/src/lib.rs](../../../crates/ezsdr-exec-native/src/lib.rs#L351) (discards `Ok(ActionId)` from `submitter.submit(action)`), [spec.rs](../../../crates/ezsdr-kernel/src/spec.rs#L1203) + [ezsdr-radio/src/lib.rs](../../../crates/ezsdr-radio/src/lib.rs#L212-L255) + [ezsdr-sink/src/lib.rs](../../../crates/ezsdr-sink/src/lib.rs#L47-L67) (action param keys `sink.request`, `radio.rx.samples`, `radio.repeat_operation` are undeclared in `VocabularyDescriptor.keys` and unchecked by `validate`/`admission`).
- **Concrete scenario:**
  1. A researcher calls `tag = rx.start(at=t1)` and later `rx.cancel(tag)` (or a Reactor/Processor books a segment and tries to cancel it). First, `ActionId` is `u64` while `Scalar::Int` is `i64` — the two halves of the Kernel cannot even agree on the ID type without lossy casting.
  2. When `rx.cancel(tag)` is submitted untimed (`at: None`), `session::compile` stamps `at: Some(earliest)` **and** records a bogus coercion (`ezsdr.action.at` -> `"asap"`) on a verb that is inherently untimed! Worse, `ezsdr-sink-capture`'s `cancel()` has to special-case `untimed || at.is_none()` to work around the fabricated timestamp.
  3. If a `Reactor` / `Processor` in `ezsdr-exec-native` submits `start()` to get its tag, `NativeExecutor` drops `Ok(ActionId)` on the floor at [L351](../../../crates/ezsdr-exec-native/src/lib.rs#L351) — a Processor can **never** learn the tag of the action it just submitted to cancel it later.
  4. Because Vocabulary action-parameter keys (`sink.request`, `radio.rx.samples`, etc.) are not declared in `VocabularyDescriptor`, typos in a cancel or booking verb pass Kernel `validate()` and admission and fail late (or get silently ignored) inside a Module.
- **Smallest change:** (a) In `CompileRule::Command`, add `timed: bool` (or stop stamping `at`/`ezsdr.action.at` coercion for untimed commands in `session::compile`); (b) constrain `ActionId` to `1..=i64::MAX` (or `NonZeroU64` <= `i64::MAX` matching `OV-16` integer profile); (c) return `Result<ActionId, _>` to components in `ezsdr-exec-native`; (d) optionally declare command param keys in `VocabularyDescriptor`.
- **Cost / what it breaks:** Touches `vocabulary_descriptor.v1.json` if `timed` is added; fixes bogus coercions in Session action logs.
- **Confidence:** `VERIFIED`

---

### `X-07` — Python -> Server -> Kernel -> Manifest loses state needed to replay a recorded Session (`RS-20`), and `Manifest.sections` / `ezsdr.capture` contradicts `RS-39` / `RS-43`
- **Questions:** Q3 (replay recorded Session future), Q4 (researcher + author)
- **Timing:** **Before the freeze** for `Manifest` / `KERNEL_SECTIONS` / Sink-Executor-Authority `sections()` hooks (`MA-46`); **Can follow** for Server waveform persistence and Python `rx.start()` timestamping.
- **Evidence:** `RS-20` ([04-run-and-session.md](../../../design/04-run-and-session.md#L188)), [pipeline.rs](../../../crates/ezsdr-kernel/src/coordinator/pipeline.rs#L1051) (`ingest_input` sets `uri: "mem:<hash>"`), [ending.rs](../../../crates/ezsdr-kernel/src/coordinator/ending.rs#L56) (only `providers` populate `Manifest.sections`), [binding.rs](../../../crates/ezsdr-kernel/src/binding.rs#L129) (`KERNEL_SECTIONS` reserves `"ezsdr.capture"`, unused anywhere), [ezsdr-server/src/lib.rs](../../../crates/ezsdr-server/src/lib.rs#L187) & [L344-L367](../../../crates/ezsdr-server/src/lib.rs#L344-L367) (`capture_memory_bytes` absent from `BindingProfile`/`Manifest`; `lengthen_feeds` mutates profile JSON), [initial.rs](../../../crates/ezsdr-server/src/initial.rs#L42) (stream names dropped from Manifest), [session.py](../../../python/ezsdr/session.py#L702) (`rx.start()` fills `self._session.now` client-side instead of `None`).
- **Concrete scenario:** A frontend tries to replay a recorded Session from its `Manifest` (promised by `RS-20`):
  1. Any TX waveform sent during the Session via `tx.repeat(iq)` / `tx.switch(iq)` was ingested as `uri: "mem:<hash>"` and **never saved to disk** by the server (even though `FileKeeper` saves component-generated waveforms). Replay cannot load the waveform bytes.
  2. `capture_memory_bytes` (which determines whether captures succeed or fail with OOM) is passed out-of-band on `Connect`, never recorded in `BindingProfile` or `Manifest` — and `ending.rs` only calls `sections()` on `providers`, so Sinks, Executors, and Authorities **cannot** write `Manifest.sections` at all (contradicting `RS-39`/`RS-43`, while `KERNEL_SECTIONS` reserves dead `"ezsdr.capture"`).
  3. Stream names from `connect(rx={"radar": [...]})` are stripped before the Manifest, and untimed `rx.start()` baked the client's stale `self._session.now` instead of `None`, making replay show a fake timed start that will be "late" or mis-aligned.
- **Smallest change:** Before freeze: either add `sections()` to Sink/Executor/Authority role traits or narrow `RS-39`/`RS-43` and remove dead `"ezsdr.capture"` from `KERNEL_SECTIONS`; move `capture_memory_bytes` into Sink binding `selector`/`environment` so it hashes into `binding.body`. Follow-up: persist Session input waveforms via `FileKeeper` (giving real URIs) and send `at: None` on untimed `rx.start()`.
- **Cost / what it breaks:** Adding `sections()` to 3 traits is a default empty-map method (near zero cost); persisting TX waveforms uses disk space in the run dir (already scoped by `FileKeeper`).
- **Confidence:** `VERIFIED`

---

### `X-08` — `ezsdr-radio` and `ezsdr-server` hardcode `x3xx` and `ezsdr.radio.{mock,uhd}`, blocking B210, N310, X410@100GbE, and third-party radios
- **Questions:** Q3 (B210/N310/X410@100GbE + unknown radio futures), Q4 (radio author)
- **Timing:** **Before the freeze** for `ezsdr.stream.sc16`'s `32767.0` constant if non-UHD radios need `32768.0` ([contract.rs](../../../crates/ezsdr-kernel/src/contract.rs#L210), `SC-4`); **Can follow** for `ezsdr-radio` / `ezsdr-server` / Python (but high urgency before v4.0 users build profiles).
- **Evidence:** [ezsdr-radio/src/lib.rs](../../../crates/ezsdr-radio/src/lib.rs#L660) (`RadioEnvelope.replay: Option<x3xx::ReplayTerms>`), [channels.rs](../../../crates/ezsdr-radio/src/channels.rs#L44) & [L193](../../../crates/ezsdr-radio/src/channels.rs#L193) (`Layout` closed to `X3xx | Ideal`, `link_gbps` only `[1, 10]`, `MASTER_CLOCK_HZ = 200e6`, closed 7-board `FrontEnd`, `Slot::A|B`), [x3xx.rs](../../../crates/ezsdr-radio/src/x3xx.rs#L436) (`performance()` caps at 800 MB/s), [catalogue.rs](../../../crates/ezsdr-server/src/catalogue.rs#L104), [L135](../../../crates/ezsdr-server/src/catalogue.rs#L135), [L178](../../../crates/ezsdr-server/src/catalogue.rs#L178) (hardcodes `RADIO`/`UHD`, refuses >1 UHD binding, rejects any other Provider module in `descriptions`), [session.py](../../../python/ezsdr/session.py#L36) & [L342](../../../python/ezsdr/session.py#L342) (`_bytes_per_sample` guesses format by `endswith("_sc16")`).
- **Concrete scenario:**
  1. **X410 at 100 GbE / N310 / B210:** `Layout` only accepts `X3xx | Ideal`, `link_gbps` rejects `100` (and USB3), `Slot` only has `A|B` (N310 has 4 channels across 2 daughterboards; B210 has variable master clock rate, not fixed `200e6`), `x3xx::performance()` caps throughput at `800 MB/s` (far below 100 GbE), and `RadioEnvelope` directly embeds `x3xx::ReplayTerms`.
  2. **Radio author adding `ezsdr.radio.lime`:** Even if they implement `Provider` cleanly against `ezsdr-kernel`, `ezsdr-server/src/catalogue.rs` explicitly rejects any Provider whose module ID is not `ezsdr.radio.mock` or `ezsdr.radio.uhd` — and Python's `_bytes_per_sample` silently miscalculates sample sizes for any custom stream format not ending in `_sc16` (e.g. `sc12` or `cs8`).
- **Smallest change:** Decouple `x3xx::*` out of generic `RadioEnvelope`/`Layout` into a per-family/generic `DeviceLayout` (arbitrary slot/channel list, numeric `link_gbps`, configurable `master_clock_hz`); add a `ProviderFactory` registry to `ezsdr-server` removing hardcoded `mock`/`uhd` branches; include stream `bytes_per_sample` / format metadata in `Connected` so Python stops suffix-guessing `_sc16`. Decide before freeze whether `ezsdr.stream.sc16` (`SC-4`, `full_scale: 32767.0`) is fixed or if radios with `2^15` scaling register a sibling contract.
- **Cost / what it breaks:** Refactors `ezsdr-radio` and `ezsdr-server` (non-Kernel Vocabulary/Module crates); keeps `ezsdr-kernel` untouched unless `SC-4` changes.
- **Confidence:** `VERIFIED`

---

### `X-09` — Dead `UpdateClass::HardwareTimed`, unverified `Run.deterministic`, and broken `ExperimentSpec.schedule` ordering (`K8`)
- **Questions:** Q1 (simplify/remove dead machinery), Q2 (`K8`, `RS-42`)
- **Timing:** **Before the freeze** — removing/changing `UpdateClass` variants or adding `ExecutorDescriptor.deterministic` touches frozen `v1` schemas; changing `K8` changes runtime timing of accepted Specs.
- **Evidence:**
  1. [module_api.rs](../../../crates/ezsdr-kernel/src/module_api.rs#L304) (`UpdateClass::HardwareTimed` has **zero** users anywhere in the workspace; `ezsdr-radio` uses `Cold`, `ezsdr-sink` uses `BlockBoundary`, `ezsdr-exec-native` rejects `HardwareTimed` in `NX-11`).
  2. [ending.rs](../../../crates/ezsdr-kernel/src/coordinator/ending.rs#L87) sets `deterministic: class == Simulation` unconditionally without checking whether `sim.seed` was supplied (absent silently defaults to `0` in [ezsdr-sim/src/lib.rs](../../../crates/ezsdr-sim/src/lib.rs#L108)) or whether any Executor/Processor is deterministic (`RS-42`, `KL-18(c)`).
  3. [pipeline.rs](../../../crates/ezsdr-kernel/src/coordinator/pipeline.rs#L844) (`K8`) dispatches **all** scheduled `ActionTemplate`s at `T0` while holding `Stop` in `self.agenda` until its instant (`KL-35`).
- **Stale/incomplete decision (Q2):** `K8` assumed scheduled Actions can all be pre-submitted to hardware queues at `T0`. That breaks the moment a Spec contains a scheduled `Stop` followed by a later `start_rx` (or a `UpdateParameter` after a `Stop`): `start_rx` for `t = 2 s` arrives at the Provider at `T0`, **before** the `Stop` scheduled for `t = 1 s` ever runs — so the Provider rejects it as busy/overlapping even though `validate()` accepted the Spec! And `UpdateClass::HardwareTimed` duplicates timing already expressed by `at: Option<AbsoluteDeadline>` + `TimingEnvelope`.
- **Concrete scenario:** (a) A researcher writes a valid `ExperimentSpec` with `schedule: [Stop(rx/s0, at=1s), start_rx(rx/s0, at=2s)]`. `validate()` passes; runtime always fails at `T0` because `start_rx` is dispatched before `Stop`. (b) A researcher runs a Simulation with a non-deterministic native Processor (e.g. wall-clock/RNG/thread-racy) and trusts `Manifest.run.deterministic == true` — getting a false reproducibility guarantee.
- **Smallest change:** (a) Dispatch scheduled `Command`/`UpdateParameter` from `self.agenda` at `instant - min_command_lead` rather than dumping all of them at `T0` ahead of earlier `Stop`s; (b) either add `deterministic: bool` to `ExecutorDescriptor` (and check explicit seed) or narrow `RS-42` so `Manifest.run.deterministic` does not claim Processor determinism it cannot verify; (c) consider dropping `UpdateClass::HardwareTimed` if no Provider needs a 4th class distinct from `BlockBoundary`/`Immediate` + `at` (user loses nothing today; if kept, document its exact Kernel contract vs `at`).
- **Cost / what it breaks:** Users lose nothing from removing unused `HardwareTimed`; agenda-based dispatch for scheduled Actions means a late hardware-queue rejection surfaces near `instant - lead` instead of `T0`, which is the honest behaviour when `Stop` precedes it.
- **Confidence:** `VERIFIED`

---

### `X-10` — `Executor::step(&mut self, until)` lacks `IslandId`, and `OV-12a` restricts off-data-thread execution to `affinity`/`rt_policy`
- **Questions:** Q3 (GPU Processor & X410@100GbE futures), Q1 (simplify multi-Island Executor plumbing), Q2 (`NX-14`, `OV-12a`)
- **Timing:** **Before the freeze** — `Executor` trait freezes at v4.0 (`MA-5`); `OV-12a` fixes what minor versions are allowed to lift.
- **Evidence:** [module_api.rs](../../../crates/ezsdr-kernel/src/module_api.rs#L1308) (`Executor::step(&mut self, until: TimePoint)`), `NX-14` ([14-native-executor.md](../../../design/14-native-executor.md)), `OV-12a` ([00-documents-and-crates.md](../../../design/00-documents-and-crates.md#L26)), [paced.rs](../../../crates/ezsdr-kernel/src/coordinator/paced.rs#L111-L145), [compile.rs](../../../crates/ezsdr-kernel/src/plan/compile.rs#L135), [KNOWN_LIMITATIONS.md](../../../KNOWN_LIMITATIONS.md) (`KL-5`, `KL-53`).
- **Stale/incomplete decision (Q2):** The Kernel allows multiple Islands to share one `Executor` instance (`compile.rs:135`), yet `Executor::step(&mut self, until)` takes `&mut self` with no `IslandId`. Thus two Islands on one Executor can **never** run concurrently, while `NativeExecutor` and `pipeline.rs` carry multi-Island multiplexing complexity for zero concurrency gain. Meanwhile `OV-12a` says off-data-thread execution may only be lifted for Islands that set `affinity` or `rt_policy` — boxing in a GPU Executor (which shouldn't require Linux `CAP_SYS_NICE` RT scheduling just to avoid stalling Capture Sinks on `ezsdr-data`!).
- **Concrete scenario:** A researcher runs a 200 MS/s capture alongside a GPU FFT Processor on a workstation without root/RT privileges. Because the Island has no `affinity`/`rt_policy`, `OV-12a` keeps it on the single `ezsdr-data` thread; every GPU launch stalls the Capture Sink, causing RX overflows (`KL-53`).
- **Smallest change:** Simplify to **one Executor instance per Island** (deleting multi-Island demuxing in `NativeExecutor`, `compile.rs`, and `pipeline.rs`), and broaden `OV-12a` so any Island/Executor may run on its own thread without requiring `affinity`/`rt_policy`.
- **Cost / what it breaks:** Users lose nothing (Islands already declare their executor); simplifies ~150 lines of multi-Island plumbing and unblocks per-Island threads / GPU workers cleanly.
- **Confidence:** `VERIFIED`

---

### `X-11` — Silent wrong results, run-killing cancel timeouts, and asymmetric verbs across Python <-> Server <-> Kernel
- **Questions:** Q4 (student + timed-experiment researcher), Q3 (`RS-30` mark omission)
- **Timing:** **Before the freeze** for `RS-30` artifact-mark omission; **Can follow** for Python/Sink UX fixes.
- **Evidence:**
  1. `RS-30` ([04-run-and-session.md](../../../design/04-run-and-session.md)), [KNOWN_LIMITATIONS.md](../../../KNOWN_LIMITATIONS.md) (`KL-48`): after `N = 1000` events of a row, omitted `RX_OVERFLOW` / `PROCESSOR_DEADLINE_MISS` events **leave no `ArtifactMark`** on captures started after the cap.
  2. [session.py](../../../python/ezsdr/session.py#L741), [ezsdr-sink-capture/src/lib.rs](../../../crates/ezsdr-sink-capture/src/lib.rs#L297-L335), `KL-22`: `rx.capture(n, at=t)` returns a bare `np.ndarray` and **silently captures later samples with no error or warning** if `t` was already past or delayed behind an earlier queued capture.
  3. [session.py](../../../python/ezsdr/session.py#L1252) (`_cancel`), `KL-53`: when `capture(timeout=...)` times out during a slow Processor, Python sends `sink.cancel`, which trips `KC-21a`'s 5 s abort timer and **kills the entire Run** (`RunEnded` instead of `CaptureTimeout`).
  4. **Two ways / missing symmetry:** `tx.repeat()` and `tx.switch()` exist in Python, but one-shot `radio.send` ([ezsdr-radio/src/lib.rs](../../../crates/ezsdr-radio/src/lib.rs#L288)) has no `tx.send()` method; Python calls it `capture_memory` while the wire/server calls it `capture_memory_bytes`; `rx` means 3 different things (list of physical channels in a profile, `{stream: [ch]}` dict in `connect()`, stream-0 handle on `sdr.rx`).
- **Concrete scenario:**
  - **Timed-experiment researcher:** Runs a long capture with periodic overflows; past 1000 overflows, `RS-30` drops marks so later SigMF/Manifest artifacts look 100% clean if inspected alone. Earlier, they called `rx.capture(1024, at=t0)` 5 ms late and silently received samples from `t0 + 12 ms` with no error and no returned timestamp.
  - **Student:** Calls `rx.capture(4096, timeout=0.5)` while a slow component stalls; instead of catching `CaptureTimeout` and retrying, `_cancel()` aborts their entire Session.
- **Smallest change:** Before freeze: when `RS-30` drops a mark-bearing event, stamp a single coalesced `ezsdr.EVENTS_OMITTED` mark on every currently open and subsequent affected artifact so no artifact can silently look clean. Can follow: add `tx.send()`; have `rx.capture(n, at=t)` raise (or explicitly opt-in to `allow_late=True` / return metadata via `capture_info`) when actual start > `t`; do not let a client-side `sink.cancel` timeout kill the whole Run when the data thread is merely busy.
- **Cost / what it breaks:** Coalesced omission mark is tiny (~15 lines in `record.rs`/`ending.rs`); making `capture(at=t)` strict on late `at` catches real timing bugs instead of hiding them.
- **Confidence:** `VERIFIED`

---

### `X-12` — `ArtifactRef` conflates immutable input references with produced capture records
- **Questions:** Q1 (simplify/split overloaded schema type), Q4 (researcher reusing captures)
- **Timing:** **Before the freeze** — `artifact_ref.v1.json` is embedded in `experiment_spec.v1.json`, `action.v1.json`, `action_template.v1.json`, and `manifest.v1.json` with `partial` as a required field.
- **Evidence:** [manifest.rs](../../../crates/ezsdr-kernel/src/manifest.rs#L24-L45) (`ArtifactRef`), [pipeline.rs](../../../crates/ezsdr-kernel/src/coordinator/pipeline.rs#L422) (`KC-9` rejects `partial: true`, non-empty `marks`, or non-empty `continuity` on inputs), [session.py](../../../python/ezsdr/session.py#L266-L278) (`waveform()` fills dead `partial: False, marks: [], continuity: []`), [KNOWN_LIMITATIONS.md](../../../KNOWN_LIMITATIONS.md) (`KL-27`).
- **Concrete scenario:** Every `ExperimentSpec` input and every Python `waveform()` call must populate 3 meaningless fields (`partial: false, marks: [], continuity: []`) that `KC-9` then spends validation code rejecting if ever non-empty. Meanwhile a researcher who feeds a captured artifact from Run 1's Manifest into Run 2's `Spec.inputs` gets refused by `KC-9` unless they manually strip `marks`/`continuity`/`partial` (`KL-27`).
- **Smallest change:** Split `InputRef { id, kind, uri, hash, size_bytes }` (with required `hash`, no `partial`/`marks`/`continuity`) for `Spec.inputs`, `ActionTemplate::TxBurst.waveform`, and `WaveformRef::Input`; keep `ArtifactRef` strictly for produced outputs in `Manifest` (with a trivial `ArtifactRef::as_input_ref()` helper in Rust/Python).
- **Cost / what it breaks:** Adds one tiny 5-field struct (`InputRef`) and deletes the `KC-9` dead-field rejection checks + Python boilerplate; users lose nothing (only gain clearer Specs and effortless capture reuse).
- **Confidence:** `VERIFIED`

---

## Coverage Map (Futures & Personas)

| Test target | Findings |
|---|---|
| **B210, N310, X410 @ 100 GbE** | `X-08` (hardcoded `X3xx`, 1/10 GbE, 800 MB/s, `200e6` MCR, `A|B` slots), `X-10` (single `ezsdr-data` thread) |
| **Unknown probed radio (user's own risk)** | `X-05` (flat `Binding.selector`), `X-08` (server hardcoded `mock`/`uhd`, Python `_sc16` suffix), `X-01` (additive evolution) |
| **Cancel booked RX segment by `start()` tag** | `X-06` (`u64` vs `i64`, `NativeExecutor` drops `ActionId`, bogus `"asap"` coercion, untyped params) |
| **Timed frequency change during stream** | `X-03` (`shared.configuration` mutates at dispatch, no Provider feedback/effective time), `X-09` (`K8` T0 batching vs `Stop`) |
| **Processor on a GPU** | `X-02` (no non-host drop guard, `MemoryDomainId` collision, `domains_connect` bypass), `X-10` (`Executor::step` & `OV-12a` thread cap) |
| **Frontend replaying a recorded Session** | `X-07` (`mem:` URIs lost, missing `capture_memory_bytes`/stream names, `sections()` Provider-only), `X-04` (raw byte-array events), `X-01` |
| **Student (first loopback)** | `X-03` (refused retune lies in getter + poisons `RfEnvelopeCheck`), `X-11` (`capture(timeout)` kills Run, `rx` overloaded) |
| **Researcher (timed multi-channel)** | `X-03`, `X-06`, `X-09` (`K8` `Stop`+`start_rx`), `X-11` (late `capture(at=)` silent, `RS-30` clean-looking artifact past 1000 events), `X-12` |
| **Author (new radio or Processor)** | `X-02`, `X-05`, `X-06`, `X-07` (no `sections()` on Sink/Executor), `X-08` (server rejects third-party Provider), `X-10` |

---

## Three I Would Do First

1. **`X-01` (Fix `OV-12` + `schema::drift` additive-evolution rule before freezing)** — This is the master lock on every other schema. Freezing with exact-equality drift + `deny_unknown_fields` on outputs turns every v4.1 optional field promised across `M11`/`R6`/`K7` into a v2 major.
2. **`X-02` (Add non-host drop guard to `SampleBlock`, give `MemoryDomainId` real identity, fix `domains_connect`)** — Directly prevents a v2 major when GPU/DMA Processors arrive, and fixes a live correctness bug (`producer == consumer` bypassing `LinkDescriptor.connects`).
3. **`X-03` (Fix `shared.configuration` / `effective` vs Provider refusals and timed updates)** — Fixes an active safety-envelope & Python-getter lie on refused commands today and unblocks timed frequency changes cleanly without breaking `KC-27` after freeze.

*(Close fourth, cheapest win before freeze: **`X-04`** — adding a control-path decoder closure to `EventKindDecl` deletes 3 `*_hot_payload.v1.json` schemas and prevents raw byte arrays from freezing into `Manifest.events.delivered`.)*

---

## Looked At and Found Sound

- **Time model** (`design/01-time-model.md`, `crates/ezsdr-kernel/src/time/`): rational tick rates with `RATIO_TERM_CAP`, checked `TimePoint`/`Duration` domain discipline, and `ClockRelation` uncertainty bounds (`T1`–`T13`) are clean and cohesive.
- **Stream continuity & burst tracking** (`BurstTracker`, `ContinuityBuilder`, `DropCarry` in `crates/ezsdr-kernel/src/stream/`): sharing one Kernel state machine across Mock and UHD prevents parity drift, and Python's `CaptureGap` / `Piece` design avoids hiding gaps silently.
- **Content hashing, integer profile, and teardown invariants** (`OV-14`–`OV-17`, `RS-6` `RunStateMachine` cleanup order, `KC-24a` lock-discipline assertions, and `OV-23` `kernel_surface` checks).
- **Wire protocol framing** (`ezsdr.protocol` 2 JSON header + raw binary body, `A1`–`A2`) and chunked `CaptureStore` accounting.

---

## Not Read & Residual Risk

- **Skipped / not read:** Forbidden summary files (`handoff.md`, `plan/maintenance/39-prefreeze-review.md`, `plan/maintenance/24-prefreeze-audit.md`); internal implementations of `ezsdr-radio-uhd` (`provider/`, `uhd.rs`, `set_time.rs`, `bundle.rs`), `ezsdr-mock-radio`, `ezsdr-sim` (`channel.rs`, `frontend.rs`, `radios.rs`, `stage.rs`), `ezsdr-sim-engine`, `ezsdr-sink-capture/{sigmf,store}.rs`, `ezsdr-server/{keeper,process,transport,watch}.rs`, `python/ezsdr/_client.py`, `ezsdr-acceptance`, and full prose bodies of `design/08`, `09`, `11`, `18` beyond cross-referenced rules and decision tables.
- **Risk to note:** Cross-layer seams verified here are `VERIFIED` directly in code/schemas, but hardware-specific UHD/Mock timing bugs or SigMF writer edge cases inside those unread internals were not audited.
