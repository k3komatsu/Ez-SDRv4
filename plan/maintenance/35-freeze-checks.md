# Freeze checklist: three read-only checks (2026-12-16)

Opus read the code and specs for three items of the v4.0 freeze checklist (handoff §4). Items 1 and 2 need no change; item 3's list was decided by the owner on 2026-12-16 and written as OV-12a ([plan/phase1/00-overview.md](../phase1/00-overview.md)): the eight refusals below with KC-2a's stepped-Provider clause (C1) added, #7 and #9 only for Islands that declare `affinity`/`rt_policy`, and NX-13 (#8), C2 and C3 left out.


Paths are relative to the repository root. V = VERIFIED, I = INFERRED.

## Item 1 — a custom propagation model's provenance in the Manifest, Kernel unchanged

**What exists today**
- ezsdr-sim has no model trait. `Medium` is a concrete struct (`crates/ezsdr-sim/src/channel.rs:268`). Its only trait is `Transmitter` (`channel.rs:237`), which is the radio's side (CH-8), not the model. V
- The model is fixed by spec: decision C2 says the `sim` Vocabulary versions the model, and the Manifest records that version (`design/11-simulation-channel.md:114`). The parameters live in the BindingProfile section `sim.channel`, whose structs use `deny_unknown_fields` (`channel.rs:25-55`). V
- The server builds one `Medium` per Run (`crates/ezsdr-server/src/catalogue.rs:184`) and passes it to each MockRadio through `with_medium(Arc<Medium>)` (`crates/ezsdr-mock-radio/src/lib.rs:598`). V
- So "the ezsdr-sim trait" does not exist yet. A user-supplied model cannot be plugged in today. V

**Where provenance can already land, with no Kernel change** (V unless marked)
1. **The Provider's own Manifest section (recommended).** A Provider hands namespaced content through `ProviderInstance.sections` (`crates/ezsdr-kernel/src/module_api.rs:520-522`). The coordinator writes each entry under the Module's namespace (`coordinator/ending.rs:55-74`, `manifest.rs:454`; RS-39, `design/04-run-and-session.md:314`). Test: `rs_39_section_namespace_enforced` (`crates/ezsdr-kernel/tests/run_session.rs:1180`). MockRadio already writes `ezsdr.radio.mock.*` sections this way (`mock-radio/src/lib.rs:533-541`). A section `ezsdr.radio.mock.channel = { "model": <id>, "impl_hash": "sha256:…" }` fits this path as it is.
2. **The model's parameters as an environment section.** An environment section is recorded in `binding.body` as parsed and is covered by the binding hash (`binding.rs:108-110`; RS-43, RS-45). A section with no registered check is informational and still recorded (`binding.rs:423`; SB-30). A Vocabulary or Extension can register an `AdmissionCheck` for it (`ezsdr-sim/src/lib.rs:84-90` is the pattern). This records what the user asked for. It is not an implementation hash.
- Not suitable: `ModuleEntry.impl_hash` (`manifest.rs:167-176`) covers only bound Modules, and the channel is deliberately not a Module (spec 11 C1, `11-simulation-channel.md:113`). `components` (`ending.rs:120`) covers only Spec graph components, and the channel must stay out of the Spec (Vision §8, §58 #8).
- `impl_hash` today is a label, not a code hash: the Mock's is `ContentHash::of_bytes(b"ezsdr.radio.mock 2.0.0")` (`mock-radio/src/lib.rs:81`; NX-3 has the same Ceiling, `design/14-native-executor.md:91`). A user's model's hash would be the same kind of label. V

**The smallest change when someone needs it** (Vocabulary + Provider tiers, can come after the freeze)
- `ezsdr-sim` (Vocabulary, a minor version): a trait covering what MockRadio calls on `Medium` (`join`, `release`, `horizon`, `missing`, `field`) plus `id()` and `impl_hash()`, implemented by `Medium`. Spec 11 amends C2: "the model is versioned by `sim`, *or* named by `id` + `impl_hash`". I
- `ezsdr-mock-radio` (Provider): `with_medium(Arc<dyn …>)`, writing the `…channel` section above. The server catalogue keeps the built-in model. A custom model is wired by the user's own Rust assembly (the server has a fixed catalogue). I
- Caveat: a Simulation Run claims `deterministic` from its class alone (RS-42, `ending.rs` RunSection). A custom model must therefore follow CH-11's determinism, or the trait's docs must require it. I

**Conclusion: done, nothing to change in the Kernel.** The id + impl_hash land in the Provider's section (RS-39). The trait itself is optional Vocabulary/Provider work after the freeze.

## Item 2 — the future config editor (plan/maintenance/34-future-config-editor.md) needs no Kernel type change

| Need named in 34 | What the frozen surface gives | Gap → tier |
|---|---|---|
| Forms built from the schemas | `schemas/experiment_spec.v1.json` (221 `description`, 29 `default`, 16 `minimum`, closed objects), `binding_profile.v1.json` (70 / 6 / 9). Enums appear as `oneOf` + `const`. All are generated from the Rust docs (OV-10). V | none |
| Better descriptions later | OV-12 allows a `description`/`title` correction in place after the freeze; only the stripped shape is frozen (`plan/phase1/00-overview.md:153`; `schema.rs:151-160`; test `ov_12_a_description_or_title_is_not_the_shape`). V | schema annotation only |
| Description, unit and range per Vocabulary key | `KeyDecl` has only `key, indexed, kind, coercible, coercion_default, update_class` (`crates/ezsdr-kernel/src/spec.rs:487-513`), and it uses `deny_unknown_fields`. `ValueKind` has no range (`spec.rs:209-222`). V | **Vocabulary tier**: a side document per Vocabulary (for example `ezsdr_radio::key_docs()` next to `document_schemas()`, `ezsdr-radio/src/lib.rs:837`). Adding a field to `KeyDecl` after the freeze is a shape change, so `vocabulary_descriptor.v2` (OV-12). V |
| Device ranges | The Provider's envelope and profile (`schemas/radio/envelope.v1.json`, `rf_envelope.v1.json`; Mock writes `envelope` to its section, `mock-radio/src/lib.rs:534`). V | Provider tier (none for the Kernel) |
| Binding `selector` forms, layout diagram (device → board/slot → front end → channel → stream) | `Binding.selector` is an opaque `BTreeMap<Ident, Value>` (`binding.rs:44`). There is no per-Module selector schema (`schemas/radio/` has none). V | Provider tier: a selector schema per Module (UHD, Mock) |
| Validation with no device | `ezsdr_kernel::plan::validate(spec, profile, &CompileInputs)` is a pure dry run: "touches no hardware" (`plan/validation.rs`, SB-37). It needs a bound `&dyn Provider` per resource: free for the Mock, but the server builds UHD by opening the device (`catalogue.rs:188`). There is no "validate only" server verb (`schemas/server/request_frame.v1.json`). V | Provider tier (a UHD instance from a stored envelope/profile, no open) + server tier (a `validate` verb or a CLI). For the Kernel, an additive public entry point: since 2026-12-25 `plan::validate` is crate-private (OV-23), so that its inputs do not freeze |
| Results shown at the key | `Violation { check, key: Option<Key>, requested, reason }` (`schemas/violation.v1.json`). Structural `SpecError`s carry a reason string, not a JSON pointer (`spec.rs:865`). V | a reason→field mapper in the editor. A pointer field later would be an additive Rust enum change on `SpecError` (not a schema document). I |
| Round-trip, unknown fields, unsupported version | A document is re-serialised canonically when parsed (RS-45), so defaults get spelled out, but the meaning stays and the hash is equal (OV-16). Unknown fields are refused, not dropped (`deny_unknown_fields` throughout). An unsupported version is refused by name (`sb_47_version_two_refused_by_name`). Opaque `environment`/`selector` keep their content (RS-45). V. No test found that checks a parse→serialise→parse identity by name. I | none. The editor should edit JSON text to keep the user's spelling |
| One HTML file with Rust in WASM | not checked (34 already marks it INFERRED). The Kernel uses threads/`std::time` in the coordinator, but `plan::validate` may build for wasm32. I | build check, not a type change |

**Conclusion: done, nothing to change.** No Kernel type is needed before the freeze. One point to record now: key descriptions, units and ranges go in a Vocabulary side document, never in `KeyDecl` (after the freeze that would mean a v2). 34 already says this ("Kernel の型に足さず，Vocabulary の側に置く見込み").

## Item 3 — refusals that may lift after the freeze without a Kernel major

Test: lifting is additive when (a) every document accepted today keeps its meaning, (b) no schema changes shape, (c) Manifests of accepted Runs are unchanged.

| # | Rule | Refusal in code (V) | Reason text (V) | Additive? |
|---|---|---|---|---|
| 1 | MA-28 (`design/05-module-api.md:254`) | `module_api/registry.rs:116-117`; `plan/islands.rs:36-38`; test `ma_28_link_registration_refuses_cross_process_in_v4` | "MA-28: cross_process links are unsupported in v4.0" | yes. `LinkDescriptor.cross_process: bool` is already in the schema (`module_api.rs:658`). V. Needs a Plugin/IPC Link Module (MA-46), which is not a Kernel type. I |
| 2 | KC-2a affinity / rt_policy (`06-kernel-coordinator.md:214`) | `coordinator/pipeline.rs:238-262`; test `kg_01_an_island_with_an_rt_policy_is_refused` | "KC-2a: <island> declares <affinity \| rt_policy>, which a device-paced class does not apply in v4.0" | yes. `IslandDecl.affinity: Option<Vec<u32>>` and `rt_policy` are already fields (`module_api.rs:800-806`), and Simulation already accepts them. V. Applying them needs a thread per Island, so lift it together with #7/#9. I |
| 3 | KC-2 RealtimeEmulation (`06:212`) | `pipeline.rs:330-331`; test `kc_02_a_wall_paced_authority_is_refused` | "KC-2: RealtimeEmulation is not in v4.0: it needs a wall-paced Simulation Engine" | yes. The `ExecutionClass::RealtimeEmulation` variant and its derivation already exist (`module_api.rs:156,170`). V. Needs a wall-paced Engine Module plus coordinator code. I |
| 4 | KC-37a device-paced child Run (`06:423`) | `pipeline.rs:1212`; test `kg_12_run_child_is_refused_in_a_device_paced_session` | "KC-37a: a device-paced Session runs no child Run: its devices are the parent's, and a child would open them again (Phase 7, KG-12)" | yes for documents and the Manifest (the `RunChild` action and `children` exist). V. Handing devices over may need a new Provider trait method, which is additive only as a provided (default) method. I |
| 5 | MA-22 resource as one node (`05:220-222` Ceiling) | `plan/graph.rs:54-55` via `islands.rs:92`; test `ma_22_cycle_rules` | "MA-22: a graph link closes a cycle" | yes. The cycle check throws its order away (`.map(\|_\| ())`), and arm order is computed apart from it (`compile.rs:174`), so finer per-port nodes change no accepted plan. Finer nodes only remove cycles. V |
| 6 | MA-29 / KC-30 Sim `next_wakeup` off the primary root (`05:258`; `06:662`) | `coordinator/stepping.rs:443-449`; test `kc_30_a_simulation_authority_waking_on_another_root_fails_the_run_naming_ma_29` | "KC-30: MA-29: in the Simulation class next_wakeup returns an instant on the primary root {root}, and the Authority returned {at}" | yes. Only Runs that used to fail are affected. `ClocksSection.relations` exists; its "none in Simulation" is doc text only (`manifest.rs:183-188`). V/I |
| 7 | NX-14 per-Island data thread (`14-native-executor.md:136`; N4 `:146`) | no refusal code. KC-46: one data thread steps every Executor and Sink in MA-30 order (`06:457`) | none (structure, not a refusal) | **only as opt-in.** Moving existing Runs onto separate threads would break KC-46's normative pass order for accepted Runs. Keyed to the existing `affinity`/`rt_policy` (#2), it is additive. `Executor::step(until)` must keep its signature (no Island argument, `module_api.rs:1305`). I |
| 8 | NX-13 `prepare` refusal (`14:134`) | none in the native Executor (it always reproduces; NX-13 is a producer obligation; the tests are NX-9's). V | — | **no.** Admitting an Executor that cannot reproduce in Simulation leaves `run.deterministic` true, because it follows the class alone (RS-42; `ending.rs` RunSection; NX-13: "The descriptor carries no determinism field"). That falsifies the Manifest (category 2). Telling the Kernel needs a descriptor field, which is a shape change, so `executor_descriptor.v2` (OV-12). V/I |
| 9 | Executor outside the data thread | no refusal code. KC-46 plus N4 "a thread of the Executor's own" rejected (`14:146`); MA-20 (`05:215`) | none | yes, as opt-in (same as #7). It is coordinator-internal; the `Executor` trait does not change. I |

**Other candidates in Kernel scope** (from searching `design/01-06,14` and `crates/ezsdr-kernel/src`)
- C1 **KC-2a, its first clause**: a stepped Provider in a device-paced class: `pipeline.rs:247`, "KC-2a: <frag> is a stepped Provider, and a device-paced class steps none (MA-30)", test `kg_01_a_stepped_provider_is_refused_in_a_device_paced_class`. Same rule as #2, and only Runs that used to fail change. It qualifies. V/I
- C2 **non-local NodeId** (TM-11 `01-time-model.md:156`, SC-6 `02:195`): `id.rs:26-27`, "X7: v4.0 accepts only node 0 (LOCAL), not node {n}". The schema already stays `uint32` (`id.rs:17`). It qualifies for documents. But the `ResourceId` string form has no node part (`id.rs:55`), so remote resources may need new grammar. Conditional. I
- C3 **an end-of-burst-only zero-length block** (S14, `02:375`, which itself says "an additive relaxation"): refused by SC-10 `len ≥ 1` (`02:206`, test `sc_10_block_rejects_invalid_shape`). Documents and Manifests are unchanged. But every consumer Module loses the `len ≥ 1` guarantee, so it is additive for documents and breaking for consumers. Owner call. V/I
- Checked and left out (not removable or not refusals): SB-47 (older major refused, by design); MA-29 one Authority per Run (design); TM "no float→Rational approximation in v4.0" (`01:220`, no refusal); K7 `SpecTime.stream` (a new field = shape change, `06:484`).

**Where the freeze definition lives.** No single document defines the freeze. The pieces are: Vision §5 tiers (`design/vision/01-…:155-180`, "frozen at v4.0, strict semver"); Vision §67 (`design/vision/11-…:329,339`); OV-12, the post-freeze shape rule (`plan/phase1/00-overview.md:153`); and the handoff §4 checklist (24-prefreeze-audit §9). The Phase 10 exit audit marked F6 "MET (as a checklist item)" (`plan/phase10/reviews/g-exit-audit.md:21`). V
- **Proposed place:** a new rule **OV-12a** right after OV-12 in `plan/phase1/00-overview.md` §6. It is where post-freeze change governance already lives, and it moves with OV-12 if the open "move OV/PO to design/" item moves them. Rejected: the Vision (no normative text, AGENTS §2); 24-prefreeze-audit (a record, not normative); handoff (present only).
- **Draft:**
  > - **OV-12a** After the v4.0 freeze, these refusals may be lifted by a Kernel minor: no schema changes shape, and every document accepted before keeps its meaning and its Manifest. MA-28 `cross_process: true`; KC-2a's stepped Provider and an Island's `affinity`/`rt_policy` in a device-paced class; KC-2 RealtimeEmulation; KC-37a's child Run of a device-paced Session; MA-22's resource as one node; MA-29/KC-30's Simulation `next_wakeup` off the primary root; KC-46's one data thread (NX-14, spec 14 N4), lifted only for Islands that declare `affinity` or `rt_policy`, with `Executor::step` unchanged. Lifting any other refusal, or lifting one of these in a way that changes an accepted Run, is a Kernel major. NX-13's `prepare` refusal is not on this list: admitting an Executor that does not reproduce needs a field the Manifest's `deterministic` can follow (OV-12). *Producer obligation* of the freeze review; none named.

**Conclusion: owner decision.** (1) Drop NX-13 from the list: lifting it is not additive. (2) Lifting #7/#9 counts only as opt-in through `affinity`/`rt_policy`. (3) Whether to add C1 (yes recommended), C2 (conditional) and C3 (consumer break). (4) Approve OV-12a as the place.

## Item 4 — which mandatory records are evidence generation (2026-12-25)

Owner 2026-12-08: the Kernel guarantees (1) a safe Run and (2) a record that does not lie; (3) generating evidence is the user's choice, and what was not chosen is recorded as such. Read from the required members of `schemas/manifest.v1.json` and the specs; nothing was measured.

| Mandatory today | Class | Why |
|---|---|---|
| `spec.hash`, `binding.hash` | 2 | identity of two small documents (RS-45); a child Run and a comparison name them; the cost is the document's size, once |
| an input's `hash` | 1, 2 | its bytes are found by it (KC-9, RS-44a) |
| transitions, `termination`, `lease`, counters, `continuity` (gaps, drops, validity) | 2 | without them the record would claim more than happened |
| a produced artifact's `hash` | **3** | made optional in the schema (owner 2026-12-25, `reviews/artifact-hash-dispositions.md`); every producer still computes it, and the choice is added when someone needs it |

Already a choice or absent when not made: `generated_waveforms` (`count`, `hash`, `keep`, RS-44c), `impl_hash`, `spec.source`, the environment capture, `estimate`. So the artifact hash was the only mandatory item of class 3.
