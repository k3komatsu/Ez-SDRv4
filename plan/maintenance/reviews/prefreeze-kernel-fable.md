# Pre-freeze review — Kernel (specs 00–06, Vision §65, `crates/ezsdr-kernel`, `schemas/*.json`)

Reviewer: Fable. Read-only; nothing was built or run. Paths are relative to `pf/src`.
`VERIFIED` = I read the code or schema behind the claim. `INFERRED` = from spec text or reasoning only.

Failure scenarios I wrote down before reading the defences (and where they landed):

1. A v4.1 needs one more optional field in a document -> **F1** (no additive path exists).
2. A Module author adds a field to a descriptor after the freeze -> **F2**.
3. A user's saved profile or Spec stops loading after a patch release -> **F3**.
4. A capture from one Run is fed to the next Run -> **F4**.
5. A Provider that speaks two Vocabularies receives a verb -> **F5**.
6. A time is written somewhere without its domain -> **F6**.
7. A frontend replays a recorded Session -> **F7**.
8. A feature frozen in the schema that no shipped path can reach -> **F8**.
9. A multi-rate Run that hangs without a message -> **F9**.
10. 4 GS/s clocks, >64 channels, GPU buffers, cancel-by-tag, timed retune -> found sound (see the end).

---

## F1 — The freeze has no additive path for documents; several decisions assume one

- **Question:** 3 (and 2). **When:** decide **before the freeze**. The rule is the definition of the freeze itself; every other "can follow" in this report depends on it.
- **Evidence (VERIFIED):**
  - OV-12 (`design/00-documents-and-crates.md:25`): after the freeze "a change of shape creates `*.v2.json`, and the older major is refused (SB-47)".
  - SB-9 (`design/03-spec-and-binding.md:172`): every object of every Kernel document refuses an unknown key.
  - Decision B7 (`design/03-spec-and-binding.md:351`): "One major at a time; a later major refuses an older document". SB-48 withdrew the migration registry.
  - Code: every reader calls `check_version(doc, &[1])` (`crates/ezsdr-kernel/src/spec.rs:1113`, `binding.rs:136`, `session.rs:340`, `manifest.rs:441`).
  - RS-48 (`design/04-run-and-session.md:243`): "Adding a member [to the Action set] is a Kernel major."
  - The decision tables nevertheless plan on additive fields: M11 "A third requirement is an additive field" (`design/05-module-api.md:358`); K7 "A later `SpecTime.stream` field would be additive" (`design/06-kernel-coordinator.md:487`); R6 "a later `(source, kind)` key is additive" (`design/04-run-and-session.md:359`). T6 (`design/01-time-model.md:257`) reasons the opposite way ("it is not [additive], because the ClockRelation schema freezes").
  - `schemas/SCHEMA_CHANGELOG.md` already calls a new enum member "Additive: a document with `arbitrary` stays valid and keeps its meaning (invariant 39)".
  - The Manifest embeds `ExecutionPlan`, `LogEntry`, `Event`, `ClockDomain`, `ContinuityMap` as typed members (`crates/ezsdr-kernel/src/manifest.rs:284-357`), so one new `GapCause` or `EpochRef` member is a Manifest major.
- **Scenario:** v4.1 wants `SpecTime.stream` (K7's own upgrade path, the fix for KL-26b). Under OV-12 that is `experiment_spec.v2.json`, the reader's set becomes `{2}`, and every Spec a user wrote for v4.0 is refused with `UnsupportedVersion`. The same holds for a new `GapCause`: every archived Manifest stops loading in the new reader.
- **Missing option:** B7 compared "integer major" against "semver string" and "exact match". It did not consider "a later version that only adds keeps the earlier one in its supported set".
- **Smallest change:** amend OV-12 and B7 with one sentence each. A shape change that only (a) adds an optional member whose absence means exactly what the older version meant, or (b) adds a member to a tagged enum, creates `vN+1` and the reader's supported set keeps `N`. Anything else is a major that refuses. No code changes now: `check_version` already takes a set, a document is hashed as parsed (RS-45), and an absent optional member is not written, so a v1 document keeps its hash. An older reader still refuses the newer document by version, so invariant 39 holds.
- **Cost:** an owner decision plus spec text. A strict non-Rust reader of Manifests must expect a higher `version` after a minor. Without the change, findings F8 and the K7/M11/R6 upgrade paths all become majors.
- **Sure:** VERIFIED (rule text and code). That the owner intends minors to add fields is INFERRED from the three decision rows.

## F2 — Descriptor structs are built by literal in every Module; an added field breaks all Module authors

- **Question:** 3. **When:** **before the freeze** (a Rust source-compatibility property cannot be added later without breaking once).
- **Evidence (VERIFIED):** only `Assembly`, `Endpoint`, `AttachedPort`, `Dispatched` and `PrepareContext` are `#[non_exhaustive]` (`crates/ezsdr-kernel/src/coordinator/mod.rs:469`, `module_api.rs:885,896,1068,1174`). Modules write `ProviderInstance { .. }` (`crates/ezsdr-radio-uhd/src/provider/mod.rs:410`, `crates/ezsdr-mock-radio/src/lib.rs:749`) and `KeyDecl { key, indexed, kind, coercible, coercion_default, update_class }` (`crates/ezsdr-radio/src/lib.rs:204`). K5 expects growth: "A second number is added only for a Kernel rule that needs it" (`design/06-kernel-coordinator.md:485`).
- **Scenario:** an N310 or X410 Provider needs a second Kernel-read number beside `min_command_lead`. Adding the field stops every third-party Provider from compiling, even though the JSON change would be additive under F1.
- **Smallest change:** mark the types Modules construct `#[non_exhaustive]` and give each a `new(required…)` constructor: `ProviderInstance`, `Resource`, `ExecutorDescriptor`, `SinkDescriptor`, `LinkDescriptor`, `AuthorityDescriptor`, `ModuleDescriptor`, `VocabularyDescriptor`, `KeyDecl`, `EventKindDecl`, `VerbDecl`, `CoerceReport`, `PrepareReport`.
- **Cost:** mechanical edits in the six Module crates and the test doubles; no schema change.
- **Sure:** VERIFIED for the list of `non_exhaustive` items and the two literals; INFERRED that the other descriptors are also built by literal.

## F3 — User-written documents pin an exact Module version and an implementation hash

- **Question:** 3 and 4 (required fields that should be optional). **When:** **before the freeze** (required -> optional is a shape change).
- **Evidence (VERIFIED):**
  - `binding_profile.v1.json`: `ModuleRef` requires `id` and `version`; `Version` requires `major, minor, patch`. `is_module` compares exactly (`crates/ezsdr-kernel/src/module_api.rs:538`).
  - `experiment_spec.v1.json`: `ComponentImpl` requires `kind, id, hash`. The native Executor refuses a different hash (`crates/ezsdr-exec-native/src/lib.rs:425`, NX-3).
  - `python/examples/env/squelch.json` hard-codes `"version": {"major": 1, "minor": 0, "patch": 0}` and `"hash": "sha256:5caf9df4…"`.
  - Decision D78 (`plan/phase1/00-overview.md:909`) rejected "highest registered" and "record the resolved version only in the Manifest". Its premise was that an unversioned binding "resolved to the lowest registered version".
- **What contradicts the premise:** a process links one version of each Module crate, so the ambiguity D78 guards against needs two registered versions of one id. The option not on the list: version absent = the single registered version of that id, refused when there are two.
- **Scenario:** `ezsdr.exec.native` goes 1.0.0 -> 1.0.1 after the freeze. Every saved profile that names it is refused at `plan()`, and every Spec that names a component of it is refused at `prepare` (NX-3). The Spec is the intent document (invariant 6, 8), yet it stops being portable across a bug-fix release.
- **Smallest change:** make `Binding.module.version` and `ComponentImpl.hash` optional. Absent means "the one registered" / "the Executor's own"; present still means exact. `plan.fragments[].instance`, `modules[]` and `components` in the Manifest keep recording the resolved values, so a replay tool can still compare.
- **Cost:** the profile's hash no longer fixes the Module version by itself (the Manifest does). One `Option` in two types, two schema regenerations, a handful of tests.
- **Sure:** VERIFIED.

## F4 — `inputs` uses the output type `ArtifactRef`, so a Spec carries capture-record shapes the Kernel then refuses

- **Question:** 3 and 4. **When:** **before the freeze** (shape of `experiment_spec`, `session_spec`, `action`, `action_template`).
- **Evidence (VERIFIED):** `ExperimentSpec.inputs: Vec<ArtifactRef>` (`crates/ezsdr-kernel/src/spec.rs:871`), `SessionSpec.inputs` (`session.rs:326`), `WaveformRef::Input { artifact: ArtifactRef }` and `ActionTemplate::TxBurst.waveform: ArtifactRef` (`event.rs:1235,1408`). `ArtifactRef` requires `partial` and carries `marks` and `continuity: [ContinuityMap]`, so `experiment_spec.v1.json` contains `ContinuityMap`, `Gap`, `GapCause`, `ChannelGap`, `Segment`, `ArtifactMark`. KL-27 (`KNOWN_LIMITATIONS.md:411`): an input listed "as its Manifest recorded it" is refused by KC-9; the workaround is to blank `partial`, `marks`, `continuity` by hand.
- **Scenario:** (a) a student copies a capture's entry from one Manifest into the next Spec's `inputs` and gets `Failed { plan }`. (b) After the freeze a new `GapCause` member changes the shape of the Spec schema, although no Spec can legally contain a gap.
- **Smallest change:** a separate `InputRef { id, kind, uri, hash, size_bytes }` for the three input positions. `ArtifactRef` stays for outputs.
- **Cost:** one new small type; four schemas regenerate; KC-9's three refusals and KL-27's first half disappear. A user loses nothing (those fields are refused today).
- **Sure:** VERIFIED (types, schema, KL-27). That KC-9 has no other use for the three fields is INFERRED from KL-27.

## F5 — `Action::Command` drops the Vocabulary namespace of its verb

- **Question:** 3. **When:** **before the freeze** (RS-48 closes the Action set; a field on a variant is a shape change).
- **Evidence (VERIFIED):** `SessionAction::Vocabulary { ns, verb, .. }` compiles to `Action::Command { target, verb, params, at }` with `ns` discarded (`crates/ezsdr-kernel/src/session.rs:275-276`). `verb` is an `Ident`, which cannot hold a dot. Providers match the bare word: `verb.as_str() == ezsdr_radio::START_RX` (`crates/ezsdr-mock-radio/src/lib.rs:2527`). RS-49's prose writes the verb with its namespace ("`radio.start_rx` on a receive stream is one").
- **Scenario:** a Provider that implements the Radio Model and a later peripheral Vocabulary (GPIO, a front-end switch) receives `Command { verb: "start" }` or `"cancel"` from either. Only the target path tells them apart, and a Reactor submitting a Command has no way to say which Vocabulary it means. Every other open name in the Kernel (keys, event kinds, contracts, sections) is namespaced.
- **Smallest change:** add `ns: Namespace` to `Action::Command` and `ActionTemplate::Command`; `compile` passes it through.
- **Cost:** two schema regenerations, the Command constructors in Modules and tests, and one more field in a Spec's scheduled Command.
- **Sure:** VERIFIED for the drop; the two-Vocabulary Provider is a future, INFERRED.

## F6 — The resolved time of an untimed Session action is recorded as a fake coercion, without its domain

- **Question:** 3 (a name and shape that mislead; invariant 32). **When:** **before the freeze** (`LogEntry`/`Outcome` shape, inside the Manifest).
- **Evidence (VERIFIED):** `crates/ezsdr-kernel/src/session.rs:233-240` pushes `Coercion { key: "ezsdr.action.at", requested: "asap", applied: <bare ticks>, reason }`. The key is declared by no Vocabulary, `requested` is a string and `applied` an integer, and the tick count names no `ClockDomain`. The cause is SB-4's one-level `Value`, which cannot hold a `TimePoint` (the same reason `at` is a Kernel field, `session.rs:22-24`).
- **Scenario:** a tool that lists a Manifest's coercions to show "what the device changed" reports a parameter that does not exist. A replay tool (F7) must know out of band that the ticks are in the Authority's primary root.
- **Smallest change:** `Outcome::Admitted` gains `at: Option<TimePoint>` (the resolved instant, written only when the Kernel chose it); the pseudo-coercion goes.
- **Cost:** one field, `rs_19_*` tests, and the Python client wherever it reads that coercion.
- **Sure:** VERIFIED.

## F7 — Session replay is promised by a frozen record that no replayer has ever read

- **Question:** 3 (a promise nobody has kept yet). **When:** check **before the freeze**; the fix, if any, is a `LogEntry` shape change.
- **Evidence (VERIFIED):** RS-20 (`design/04-run-and-session.md:188`): "*Producer obligation:* a frontend that replays Sessions; none exists. *Test:* none." Spec 06 §13a lists "Replay" as deferred. `LogEntry` is `{ seq, time, action, waveform, outcome }` (`session.rs:132`). R3 justifies the closed envelope by replay ("then nothing could be replayed").
- **What I could not confirm from the record alone (INFERRED):** whether a timed entry's `at` can be re-applied. It is an absolute `TimePoint` in a domain whose id is allocated at run time (TM-11), on an epoch the Provider sets at connect. Replay then works only if ids are allocated in the same order and the epoch restarts at the same value; under a `Pps` or UTC-set epoch the recorded instants are in the past. F6's domain-less tick adds to this.
- **Smallest change:** write the replayer once, as a test in the Simulation class: run a Session, re-apply its admitted entries from the Manifest alone (plus the waveform bytes), and compare the two Manifests under the determinism projection. If it passes, the shape is proven. If it needs something the entry lacks, that is the field to add before the freeze. If this is not worth doing, reword RS-20 so that it promises a record, not a replay.
- **Cost:** one test of about a hundred lines, or one sentence.
- **Sure:** VERIFIED that nothing exercises it; the failure itself is INFERRED.

## F8 — Detached Leases, `Adopt` and `Renew` are frozen surface with no reachable user path

- **Question:** 1. **When:** can follow **only if F1 is adopted** (otherwise re-adding them later is a major, which is the one reason to keep them now).
- **Evidence (VERIFIED):** the only server refuses the mode: "EA-10: this server ends its Session when its input ends (EA-15), so nothing could adopt a Detached Lease" (`crates/ezsdr-server/src/lib.rs:351-353`). The Kernel carries `LeaseMode::Detached { ttl_ms, renewable }`, `SessionAction::Adopt { token }` and `Renew`, `StopCause::LeaseExpiry`, three `RunError` variants, the token and its "empty in a log entry" rule (`run.rs:314`, `session.rs:86-92`, RS-21…RS-24, decision R5).
- **What a user loses if it goes:** nothing today. What stays if it is kept: a shared-secret adoption design frozen before any client has used it end to end.
- **Smallest change:** with F1, remove `Detached`, `Adopt`, `Renew` and `LeaseExpiry` from v4.0 and re-add them when a server can hold a Run past its client. Without F1, keep them and say in `KNOWN_LIMITATIONS.md` that no shipped server grants one.
- **Same class, smaller (VERIFIED by grep, no Vocabulary or Module uses them):** `ResourceReq.needs` / `SubResourceReq` / `AdmissionResult.needs` (SB-36; its only example is a smart antenna that does not exist). Same recommendation and the same dependence on F1.
- **Cost:** deleting about two hundred lines plus tests; the risk of any deletion this close to a freeze.
- **Sure:** VERIFIED for the server refusal and the `needs` grep (`crates/*/src`, `python/ezsdr`).

## F9 — KC-15's common start instant becomes unchangeable, and today it waits without saying why

- **Question:** 4 (and 3). **When:** the message can follow; the rule itself cannot change after the freeze, because a different T0 changes every accepted multi-rate Run (OV-12a's "changes an accepted Run").
- **Evidence:** KC-15 (`design/06-kernel-coordinator.md:252`): T0 is a multiple of the least common multiple of the numerators of every stream clock's ratio. KL-65 (`KNOWN_LIMITATIONS.md:504`): "the Run stays armed and starts later than `start_lead_ns` says, with no message naming the cause"; 17 s for four streams, over an hour for five; "This is Ez-SDR's rule, not a limit of the device." Owner Ceiling of 2026-12-24.
- **Scenario:** a researcher sets five receive rates for a multi-band measurement. `connect` does not return for an hour and nothing says why.
- **Smallest change:** keep the rule, and at `arm` compare the computed wait with `start_lead_ns`: record a warning that names the rates and the wait, and refuse above a bound (the profile's `ezsdr.time` section could carry it). This is a refusal added before the freeze, which OV-12a then allows to be lifted.
- **Cost:** a few lines in `arm`; one owner value for the bound.
- **Sure:** VERIFIED for the rule; "no message" is KL-65's statement, not re-read in code (INFERRED).

## F10 — Smaller items

- **F10a (Q2, text only, VERIFIED):** decision M11 says "`ComponentDescriptor.requires` — Two typed fields (MA-36)"; the type and schema have one, `executor_kind` (`experiment_spec.v1.json`, `ComponentRequires`). The decision row describes a shape that no longer exists, and its "additive" upgrade path is F1.
- **F10b (Q3, INFERRED):** `EpochRef` is `Utc1970 | Arbitrary { set_by } | Pps { set_by }` (`time/domain.rs:25`). "Tick zero is UTC" and "every whole second is a PPS edge" are independent facts; a GPSDO-timed B210, N310 or X410 has both and can record only one. Nothing reads `Pps` outside the UHD Authority (grep), so this is a record-quality limit. With F1 a fourth member is a minor; without F1, decide now.
- **F10c (Q4, VERIFIED):** an undeclared key under a known prefix (a typo such as `radio.rx.gian`) is refused as `UnknownKeyPrefix` (SB-2). The refusal is right; the name says the prefix is unknown when it is the key. A rename is free before the freeze and a major after (`SpecError` is public).
- **F10d (Q4, VERIFIED):** placing one component costs the user two magic ids, `"id": {"node": 0, "local": 0}` and `"memory_domain": {"node": 0, "local": 0}` (`python/examples/_squelch.py:39`), because `NodeId` is in every id for Vision §49's multi-node future and SC-6 gives a memory domain no name. I would not remove `node` now (it cannot be added later), but the Easy API or the server should fill both; that is outside the Kernel and can follow.

---

## The three I would do first

1. **F1** — decide what "additive" means for a frozen document. It is one paragraph and it sets the price of every other shape in the Kernel.
2. **F3** — make `Binding.module.version` and `ComponentImpl.hash` optional. Without it the first patch release after v4.0 breaks users' saved files.
3. **F4** — give inputs their own `InputRef`. It removes a known user trap (KL-27) and takes the capture-record shapes out of the Spec schema.

F2 is next: cheap, mechanical, and impossible to do later without one break.

## Looked at and found sound

- **Time model (spec 01, decisions T1–T13).** Integer ticks, domain-tagged durations, no ordering operators, exact vs relation conversion. `RATIO_TERM_CAP` is a constant (`time/domain.rs:19`), not a schema `maximum` (`clock_domain.v1.json` has only `minimum: 0`), so T1's widening path for a 4 GS/s clock is real.
- **Channel ceiling (S1).** The 64-channel mask is private and `SampleBlock` is not a document (S18), so widening stays in memory.
- **GPU Processor.** `MemoryDomainId` without a Kernel kind (S6), opaque `BufferRef`, host bytes only through `host_bytes()` (K2), `executor_kind` / `impl.kind` / per-component memory domain in MA-39. No host slice is baked into a role trait (invariant 34). INFERRED: no GPU Executor exists to prove it.
- **Cancel one booked segment by its tag (KL-66, #168).** `Outcome::Admitted.dispatched` returns `ActionId`s, `Dispatched.id` gives the Provider the same id, and a `Vocabulary` verb compiling to `Command` with an integer param is a Vocabulary-only addition. No Kernel change is needed (F5 would make it cleaner).
- **Frequency change at a set time during a stream.** `SetParameter { at }` -> class-pending update -> `UpdateParameter { class: hardware_timed, at }` (RS-14, RS-52). The class comes from the target's declaration, not from the caller.
- **An unknown radio from probed ranges.** `environment` and Manifest sections are open JSON, `selector` is a `Value` map, capabilities are `One | Range | AnyOf`. The Kernel needs nothing new; the risk statement belongs to the Vocabulary's fidelity declaration.
- **Closed envelope, open verbs (R3)**, event kinds owned by Vocabularies (R6, Vision issue 9), admission as one check set at three stages (RS-17), cleanup order with dispatch frozen first (R2), no `Failed` state (R1).
- **Hashing (OV-14…OV-17).** The algorithm is named in the value; the integer profile is a stated deviation; document identity and value identity are kept apart above 2^53.
- **Constraint set.** `Min`/`Max` look like `Range` with one bound to the matcher (`binding.rs:297-302`) but the Radio Model picks differently for each (`crates/ezsdr-radio/src/channels.rs:1066-1068`), so they are not two spellings of one request.
- **`ExecutionClass` derived and cross-checked (M10)**; `RealtimeEmulation` kept as a refused enum member is the cheap choice.

## Not read

- Spec 06 beyond KA-8, KC-15, KC-16, its decision table and deferred list: the stepping loop, admission steps KC-24, the device-paced rules, events and ending. `crates/ezsdr-kernel/src/coordinator/*` except by grep.
- The generated-waveform keeper (`coordinator/keep.rs`, RS-44b…d, KL-57) and whether `keep` belongs in the Kernel.
- Spec 02's rules past SC-9 (gap flags, burst tracker, continuity algorithm) and `stream/*.rs`; I read the types and decisions only.
- Spec 04's cleanup, Lease, Policy and Manifest rules in full (RS-1…RS-11, RS-21…RS-47); I read RS-12…RS-20, RS-48…RS-52, the types and decisions.
- Spec 05's role-trait rules (MA-1…MA-30) and update-class rules UC-1…UC-6; I read the types, decisions, MA-34…MA-42 and the trait signatures.
- All Kernel tests, `kernel_surface_allow.txt` entry by entry (321 lines, 118 `NEW:`), Vision parts other than §65, the `design/v4-vision-*` audits, and `plan/phase*/00-overview.md` except decision D78.
- Schemas other than `experiment_spec`, `binding_profile`, `session_spec` and `clock_domain`; `manifest.v1.json` only through `manifest.rs`.
