# A20: which Kernel types can gain a member after the freeze

Tree read: `wt-cn` at `7703188e`. `K/` is `crates/ezsdr-kernel/src/`. V = VERIFIED (read, compiled or counted), I = INFERRED.

## Recommendation

1. **16 structs** get `#[non_exhaustive]` and a constructor: the 13 of KF F2, plus `ArtifactRef`, `Violation` and `ScheduleHandle` (A24).
2. **12 enums** get the attribute: 5 error enums, 4 that are only read in records, 3 that a Module declares and the Kernel reads. Every enum that tells a Module what to do stays closed.
3. **Documents and Kernel-made records get no attribute** (60 structs). One new rule says a minor may add a member to them, and that building one by Rust literal is outside the promise. Without this rule OV-12b does not work in Rust: its last paragraph (`design/00…:45`) makes a new field a major.
4. **No trait change.** Every likely addition fits a method with a default, or a member of a type above.
5. Every open type on the allow list carries its verdict, and a test compares it with the attribute.

Cost (V): 43 literals in shipped crates, 155 in tests, 1 match arm in `ezsdr-server`. No schema changes.

**For the owner:** the list is 16 structs, not about 13; the 12 enums (one overturns a recorded decision, §2); the rule for documents (§4); the new name and refusal text (§5).

## 1. Structs

**Rule.** A struct gets the attribute when shipped code outside the Kernel builds it to *declare or report* something to the Kernel, and a member left out can mean "not stated". Identities, values, and types with another way to grow stay closed.

The allow list has 112 open structs (all fields public; `testing` items excluded). 3 already have the attribute: `PrepareContext`, `Dispatched`, `AttachedPort`.

### 1a. The attribute and a constructor (16)

"Sites" are literals outside the Kernel crate, shipped + test. "Grew" is what the struct gained from September to December 2026 (`a20-exp/growth.py`, V).

| Type | Built by | Plausible optional member | Constructor | Sites |
|---|---|---|---|---|
| `ProviderInstance` | Provider | a second envelope number (K5); "hands its device to a child Run" (KC-37a). Grew `min_command_lead` | `new(id, module, tree, fidelity, driving, min_command_lead)` | 2+2 |
| `Resource` | Provider | another fact the Kernel reads per node. Grew `ports`, `shareable`, `memory_domains` | `new(id, kind)` | 2+5 |
| `ExecutorDescriptor` | Executor | "takes commands", "own thread", "reproduces": OV-12a names all three | `new(module, kind, memory_domains, impl_kinds)` | 1+7 |
| `SinkDescriptor` | Sink | "accepts blocks of no samples" (OV-12a) | `new(module, kind, memory_domains, contracts, artifact_kinds)` | 1+5 |
| `LinkDescriptor` | Link | a transfer property of a GPU link | `new(module, kind, connects, policies, cross_process)` | 1+6 |
| `AuthorityDescriptor` | Authority | "can hand the device over" (KC-37a) | `new(module, governs, pacing)` | 2+9 |
| `ModuleDescriptor` | every Module | licence, source, build | `new(module: ModuleRef, roles, vocabularies)` | 6+8 |
| `VocabularyDescriptor` | Vocabulary | a new kind of declaration | `new(id, version)` | 3+3 |
| `KeyDecl` | Vocabulary | unit, help text. Grew `update_class`, `indexed` | `new(key, kind, coercible, coercion_default)` | 3+12 |
| `EventKindDecl` | Vocabulary | payload schema | `new(kind, default, severity)` | 3+7 |
| `VerbDecl` | Vocabulary | the keys its params may hold | `new(verb, compiles_to)` | 4+6 |
| `CoerceReport` | Provider | a per-key note | `Default` (exists) | 0+0 |
| `PrepareReport` | Provider, Executor, Sink | grew `components` on 12-27 | `Default` (to derive) | 4+71 |
| `ArtifactRef` | Sink | sample format, a second file. Grew `contract` | `new(id, kind, uri, size_bytes, partial, continuity)` | 1+6 |
| `Violation` | a Vocabulary's check | `resource`: `RejectedConstraint` and `PreviewedCoercion` have it; here the radio check writes it into the text (`ezsdr-radio/src/lib.rs:685`) | `new(check, reason)` | 7+7 |
| `ScheduleHandle` | Authority | the Authority's identity (A24) | `new(root, ticks, seq)` | 3+1 |

- `CoerceReport` and `PrepareReport` have no required member, so `Default` is their constructor. Clippy's `field_reassign_with_default` does not fire on a foreign `#[non_exhaustive]` type (V, `a20-exp/ne`).
- `ScheduleHandle` is `Copy + Ord + Hash` (`K/time/authority.rs:9`), so a later member must be too. A `u64` identity is.
- If the owner wants fewer, drop `Violation` first: it has not grown yet, and its text can carry the resource.

### 1b. Closed (33): a new member is a Kernel major

| Group | Why it can stay closed |
|---|---|
| `ClockDomainId`, `MemoryDomainId`, `IslandId`, `DataLinkId`, `ModuleRef`, `ProfileRef`, `PortRef`, `Version`, `VocabularyRequirement` | identities; one more member is another identity |
| `AbsoluteDeadline`, `Validity`, `Segment` | values |
| `BlockHeader` (9+36), `BufferRef` | `SampleBlock`'s fields are private (`K/stream/block.rs:182`), so a new fact arrives as `SampleBlock::with_…` and an accessor. A GPU fence or stride belongs to the owner of `handle` (SC-7) |
| `BurstOpen` (4+11) | it grew once, but `BurstTracker` already takes later facts by setter (`set_late`, `set_actual_start`) |
| `StepOutcome` (6+41), `StopOutcome` (1+12), `Driving` | the trait can gain a method with a default; a driving fact can go on `ProviderInstance` |
| `ModuleError`, `DataContract` | `detail` and `attributes` are open maps |
| `Requested`, `RejectedRequest`, `Coercion`, `Warning` | complete as they are; the Kernel wraps `Coercion` when it adds a resource (`PreviewedCoercion`) |
| `ClockEstimate` | offset and drift bounds complete a linear error model |
| `DropCarry`, `Factories`, `BuildInfo` | a counter pair; one flag per role (a sixth role is a major anyway); built only by a runtime |
| `Port`, `Fidelity`, `Event` | see the costs below |
| `ComponentActionRefusedPayload`, `ComponentDeadlineMissPayload` | fixed 32-byte layouts |

**What this costs.** These become majors, or need the detour named:
- `Fidelity`: a sixth aspect. A Provider can state it in `sections`, but the Run's weakest value would not cover it.
- `Event`: a member beside `payload`. The payload is open JSON.
- `Port`: an "optional port" flag. For a Provider's port it can go on `Resource`; for a component's port there is no detour.
- `BlockHeader`: a new fact is not in the header that `ContinuityBuilder` and `BurstTracker` read.

### 1c. Read (60): documents and Kernel-made records, no attribute

- **A user or client writes them, mostly as JSON:** `ExperimentSpec`, `SessionSpec`, `BindingProfile` and their parts, `InputRef`, and the `Component*` types, `ParamDecl` and `IslandDecl` that an Executor reads.
- **The Kernel makes them:** `Manifest` and its sections and records, `AdmissionResult`, `ExecutionPlan`, `Fragment`, `DataLinkDecl`, `ContinuityMap`, `Gap`, `BurstRecord`, `SampleClockRecord`, `ClockDomain`, `LogEntry`, `Policy`, `EventRecord`.

Shipped code outside the Kernel builds none of the 60 by literal and destructures none without `..` (V, counted). A new member therefore breaks no shipped Module; it can break a test that builds one.

## 2. Enums

**Rule.** An enum gets the attribute when an outsider only reads it to report it, or only writes it for the Kernel to act on. An enum on which a Module must act stays closed.

The attribute forces a wildcard arm outside the Kernel crate, also in our own Mock, UHD and Executor crates. For an instruction, losing the compiler's list of places to change costs more than the major. The attribute also does not relax OV-12a's condition 2: the Kernel must still gate a new alternative by what the Module declares.

| Verdict | Enums |
|---|---|
| **Attribute: errors** (5) | `StreamError`, `TimeError`, `RunError`, `SpecError`, `RunHandleError` |
| **Attribute: read in records** (4) | `GapCause`, `EpochRef`, `StopCause`, `EventSource`. Three of the four grew since September. KF F10b already names a fourth `EpochRef` (GPSDO on N3xx, X4xx) |
| **Attribute: a Module declares, the Kernel reads** (3) | `CapabilityValue` (a stepped range), `CompileRule` (a new compilation), `ModuleErrorKind` |
| Has it already | `Endpoint` |
| **Closed: instructions** | `Action`, `ActionTemplate`, `SessionAction`, `Target`, `WaveformRef`, `LatePolicy`, `LateOutcome`, `UpdateClass`, `StopMode`, `Constraint`, `BackPressure`, `PublishOutcome`, `Direction`, `PortDirection`, `CheckStage`, `GeneratedWaveforms` |
| **Closed: fixed sets** | `Value`, `Scalar`, `ValueKind`, `Severity`, `Reaction`, `CoercionPolicy`, `Role`, `Pacing`, `ExecutionClass`, the four fidelity enums, `RunState`, `Stage`, `CleanupStep`, `CleanupMode`, `Termination`, `Outcome`, `RunKind`, `BurstEnd`, `BurstState`, `BurstStep`, `Converted`, `Rescaled`, `ClockDomainKind`, `SampleClockOwner`, `HashError`, `ResourceIdError` |

- **Cost (V).** I marked all 12 in a scratch copy and ran `cargo check --workspace --all-targets` (default features). One place failed: `run_error` in `ezsdr-server/src/lib.rs:788`. With one more arm there, everything compiled.
- **This overturns a recorded decision.** `RunError` was "kept exhaustive" (`session-replay-dispositions.md:12`). The reason given was that two *removed* variants had no future use. It did not weigh new ones, and the enum gained some twice (09-22 and 10-11).
- **What stays a major, and is the likeliest regret:**
  - `Constraint`: it gained `Nearest` on 12-28. Two shipped exhaustive matches exist, and a wildcard would ignore what a user asked for.
  - `WaveformRef`: a waveform that already lies in device or GPU memory.
  - `LatePolicy`: a fourth policy.
- **A new member of a variant** (such as a tag on `Action::TxBurst`) stays a major. `TxBurst.metadata` and `Command.params` are open maps, and a radio refuses `metadata` it does not know (RM-14), so nothing is ignored silently. `UpdateParameter`, `SetTimer`, `Emit` and `Stop` have no such map.

## 3. Traits and signatures

A minor can add a method with a default to any of these traits. I found nothing that forces a major for the likely additions:

| Addition | Where it goes |
|---|---|
| #168 cancel one segment | a radio verb that compiles to `Command` |
| #169, #170, #172, #175 | the selector and the radio Module; both opaque to the Kernel |
| #171 | the radio Module's declaration |
| #173 frequency and UTC for the Sink | `PrepareContext` can grow; a change during the Run is already an event (I) |
| #174 a warning before the start | `CoerceReport.warnings` or `PrepareReport.warnings` |
| N3xx, X4xx | `EpochRef`, `ProviderInstance`, `Resource` |
| HackRF, no device time | `ClockEstimate` (TM-13d) (I) |
| GPU buffers | `BufferRef.handle`, `MemoryDomainId`, `LinkDescriptor`; `Link::create` takes `DataLinkDecl`, which may grow (§1c) |

Two limits to know. Neither needs a change now.
- **`EventSink` has two methods that are "required, with no default, so a wrapper cannot silently lose the route"** (`K/event.rs:476`). After the freeze a new route must have a default, so an outside wrapper loses it silently. Outside the Kernel only a test double implements the trait today. The default should return an error, as `submit_generated`'s does.
- **`AdmissionCheck::check` takes four positional arguments** and sees neither the Action nor its instant. A check that needs them (an envelope that depends on time) gets a second method whose default calls `check`.

## 4. Costs

**Order mistakes.** Only two constructors would take two arguments of one type, and both avoid it:
- `ModuleDescriptor` has `version` and `kernel_api`. `new` takes a `ModuleRef` and fills `kernel_api` with `KERNEL_API`, which all six shipped Modules write today (V).
- `VocabularyDescriptor` has `id` and `prefix`. `new` takes `id` and sets `prefix` to it, as all three shipped Vocabularies do (V). A Vocabulary with another prefix sets the field; a wrong one is refused at registration when a key is not under it (MA-34).

No builder and no new types are needed.

**Forgotten members.** A member is an argument, even with a default, when leaving it out makes a *claim* and not "not stated":

| Argument | What forgetting it would claim |
|---|---|
| `ProviderInstance.min_command_lead` | absent means zero (`K/module_api.rs:475`): "this radio needs no lead", so the Kernel plans timed Actions with no allowance |
| `ModuleDescriptor.vocabularies` | "speaks none", which skips the version check at registration (`K/module_api/registry.rs`) |
| `ArtifactRef.continuity` | a capture with gaps would look like one without a record of them |

The other optional members fail loudly or honestly when forgotten:
- a missing `update_class`, `indexed`, `checks` or `memory_domains` leads to a refusal;
- a missing `profile` is refused when the binding names one (`K/plan/validation.rs:218`);
- `PrepareReport.coercions` is compared with what `coerce` returned (MA-12);
- a missing `hash`, `contract` or `impl_hash` reads as "none stated".

A member added *after* the freeze is never reported by the compiler. Its rule must say what absence means (OV-12b already demands this).

**Test literals (V).** `types.py` counts too many, because it also counts `-> T {`. I counted with a `syn` parser. On the Kernel's tests it agrees exactly with the compiler: 143 E0639 errors. All 155 sites:

| Where | Sites |
|---|---|
| `ezsdr-kernel/tests/spec_binding.rs` | 74, of which 62 are `PrepareReport` |
| `ezsdr-kernel/tests/support/doubles.rs` | 32 |
| `ezsdr-kernel/tests/module_api.rs` | 12 |
| `ezsdr-sink/tests/sink_vocabulary.rs` | 11 |
| all others | 26 |

- No `testing` helper is needed: `new` is public. Add one function to `spec_binding.rs`, `report(effective, coercions) -> PrepareReport`, and most of the 62 become shorter lines.
- Struct update does not work across crates (E0639, V). The few `..base` sites become `let mut x = base; x.f = …;`.
- Code inside the Kernel crate is unaffected, so its own literals stay.

**Documents.** Marking all 60 "read" structs would touch 286 more test literals and help only an embedder who writes documents as Rust literals. Instead, a new rule in `design/00`, next to OV-12b (proposed text):

> **OV-12c** A Kernel minor may add a member to a public struct, or an alternative to a public enum, that is `#[non_exhaustive]`, and a member to a struct the allow list marks `read`: a document or a record that a document's author or the Kernel makes. Rust code that builds a `read` struct by literal, or names all its members without `..`, may stop compiling at a minor; a document is built from JSON. A member of a `closed` struct, a variant of a `closed` enum and a member of any variant are a Kernel major.

OV-12b's last paragraph then points to it. The failure is a compile error, never a silent one. If the owner prefers the compiler to say it, marking only `ExperimentSpec`, `SessionSpec`, `BindingProfile`, `SpecPolicies` and `Manifest` costs 6 test literals; their nested types would still need the rule.

**Schemas do not change (V).** `schema_freeze` passes in the scratch copy with all 28 attributes on. In `a20-exp/ne`, the schema and the refusal of unknown members are the same with and without the attribute.

## 5. A33: the name

**`UnknownKey`.** It is raised in four cases: a malformed key (`K/spec.rs:91`), a key whose Vocabulary the Spec does not declare (`:1070`), an `ext.` key with no Module (`K/plan/validation.rs:469`), and a key no Vocabulary declares, such as the typo `radio.rx.gian` (`:474`). The prefix is unknown in only some of them; the key is unknown in all. It also reads like its neighbour `UnknownField`.

Alternative: `UndeclaredKey`. It is more exact for the last three and wrong for a malformed key.

The text needs the same fix, or a typo still reads "has a prefix no declared Vocabulary owns" (`K/spec.rs:974`). Proposed: `key "…" is not known`, followed by the reason the caller already appends. This changes a refusal text, so it is the owner's. The rename touches 34 lines: 8 in the Kernel, 21 in tests, 5 in `design/`. No schema or Python code names it.

## 6. Order of the change

Each step leaves the tree green.

1. **Constructors, no attribute.** Add the 14 `new` functions and derive `Default` for `PrepareReport`.
2. **Move the callers,** crate by crate: the 43 shipped sites, then the 155 test sites. Up to 13 of the 6802 mutation rows have an anchor inside a literal that moves (J270, J271, J276, P64, P124, S4A-11, N116-4, N73S2-40, N74S2-TREE-ORDER, N74S2-TREE-COUNT, P10F1-13, CTR-1, CTR-2). Re-anchor them in the same step; `rules.py` reports a miss.
3. **Attributes, verdicts and rule together.** The 28 attributes, the server's arm, the tags and test below, OV-12c, OV-23, and the listings in `design/` that show these types.
4. **The A33 rename,** as its own commit.

**Keeping the list true.** Each open type's line in `kernel_surface_allow.txt` ends in a tag: `@grows`, `@read` or `@closed`. `allow_list()` strips the tag before its present checks (one of them limits a token to six words). A new test, `ov_12c_every_open_type_has_a_verdict`, walks the same `syn` items as OV-23 and fails when:
- an open struct or an enum has no tag, or another item has one;
- `@grows` and `#[non_exhaustive]` do not go together;
- an enum is tagged `@read`.

So a new open struct cannot land without a decision. The test needs its own red case on a small source text, like its neighbours. The existing three structs, `Endpoint` and `Assembly` are tagged `@grows` too.

**Mutation rows: three.**
- remove the attribute from `ProviderInstance` (killed by the new test);
- `ProviderInstance::new` stores `None` for the lead;
- `ArtifactRef::new` stores an empty `continuity`.

The last two need a check that some existing test kills them; if none does, one short test of the constructors.

## Left out

- **Public types of the Vocabulary and support crates** (`ezsdr-radio`, `ezsdr-sink`, `ezsdr-sim`). They have their own versions; only the Kernel's list was asked for. `StageImpl` and `Why` are done.
- **Builders, sealed traits, attributes on single variants.** Nothing likely needs them.

## Not checked

- The full test suite and the UHD feature build with the change applied.
- The struct attributes were compiled only for the Kernel's tests and for the crates that do not depend on a crate that failed. The other sites come from the `syn` counter, which cannot read `json!` bodies; those hold no such literal that I know of (I).
- Issue texts #168 to #175 were read, not designed.

## 8. After the reviews (Astra FAIL 3 major, Neon FAIL; 2026-12-28): what is built

This section wins over the ones above where they differ.

1. **No `read` exemption.** A Rust minor must not break a crate that asks for `^4`. Every open struct the note called `read` gets the attribute too. The 286 test literals stay as they are: structs carry `#[cfg_attr(not(feature = "testing"), non_exhaustive)]`, and a `testing` build (dev-dependencies only, OV-20) may still build them by literal. Shown on a two-crate example: a shipped crate's literal is refused by a plain `cargo check` (E0639) and NOT by `--all-targets`, so the gate's `cargo check` of the shipped crates is what guards it. Enums carry the plain attribute.
2. **Constructors** as in 1a, with these changes: `PrepareReport::new(effective, coercions)` (and `Default` only if the Kernel itself needs it); `VocabularyDescriptor::new(id, version, event_kinds)`, its doc comment naming `checks` and `prefix` as what silence leaves out; `KeyDecl::new` takes `indexed` too; `ScheduleHandle::new(at: TimePoint, seq)`; `ProviderInstance::new` takes `profile: Option<ProfileRef>`; `InputRef::new(...)` (a component builds one, `ezsdr-acceptance/src/beacon.rs:89`, `responder.rs:195`), `Fidelity::new(all five)`, `BlockHeader::new(...)` (flags none, all channels valid, nothing lost).
3. **Added to the growing list:** `WaveformRef` (enum: a waveform that lives in device memory), `BlockHeader`, `Fidelity`, `InputRef`. Shipped matches on `WaveformRef` outside the Kernel get an arm that refuses or declines, never one that passes on.
4. **Enums:** the note's 12 and `WaveformRef`. `RunHandleError` keeps the attribute: the server's new arm answers `protocol` with the error's own text, which is told, not hidden. `ModuleErrorKind` keeps it: an unknown kind is an ordinary failure (the Run fails); its doc says a new kind must state its routing. `EpochRef`: an unknown epoch gives no timing guarantee; `EventSource`: an unknown root is refused. Check that the UHD Module's matches do so.
5. **Closed, against Neon's minors:** `BurstEnd`, `Port`, `Event`, `StepOutcome`, `Requested`, `Constraint`, `LatePolicy`, `Action`, `Factories`, variant fields. Reasons as in 1b and Astra section 3. `BurstEnd` alone may take the attribute if no shipped crate matches it (it is a record).
6. **OV-12c:** "A Kernel minor may add a field to a `#[non_exhaustive]` struct, optional and left out by its constructor, and a variant to a `#[non_exhaustive]` enum, when OV-12, OV-12a and OV-12b allow the change in the document and in the behaviour. A field or a variant anywhere else, and a field of an existing variant, is a major. The `testing` feature is outside this promise." No tags; the test compares each closed open-struct's field names and each closed enum's variant names with a committed list, so that adding one fails with the rule's id. Smallest form that does it, inside `kernel_surface.rs` and its allow file if that already lists fields.
7. **A Provider's silent change** (found by both reviews): `collect_prepare` accepts a report that applies the value `coerce` gave but does not list the coercion, against MA-12 and SB-44. Refuse it (`ezsdr.coercion`), failing test first. For a Provider only; SB-46's path of a Sink is unchanged.
8. **A33** separately, last commit: `SpecError::UnknownKeyPrefix` becomes `UnknownKey`, its text `key "…" is not known` with the producer's reason after it (each producer gives one).
9. `RunError` was kept exhaustive by a review disposition of ours (`session-replay-dispositions.md:12`), not by the owner; its reason spoke of removed variants only.
