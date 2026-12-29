# Pre-Freeze Consistency Review — Ez-SDR v4 Kernel

Scope: consistency of the post-2026-12-25 changes (`kernel-since-1225.diff`) with each other and with unchanged code, specs (`design/00`–`18`, Vision, `KNOWN_LIMITATIONS.md`), schemas (`schemas/**/*.json`), crates (`crates/`), and `python/`. Strictly read-only; no builds or tests were run.

---

## Findings

### F-1 — `SB-5` contradicts `SB-6` and `RM-8` on `Constraint::Nearest` (the documented replacement for `min`/`max` is refused)
- **Class**: 1 (Wrong — normative spec contradicts another normative spec and code refuses what the spec instructs authors to write).
- **Severity**: **blocker** — `Constraint` is a closed enum frozen by `OV-12c` (kernel_surface_shapes.txt) and experiment_spec.v1.json. Whether bounded `Nearest` admits an out-of-range `value` (or `SB-5` narrows its claim) must be settled before freeze so `SB-5`, `SB-6`, and `RM-8` agree.
- **Evidence**:
  - `SB-5` (03-spec-and-binding.md): *"What `min: X` asked is `nearest { value: X, min: X }`, and `max: X` is `nearest { value: X, max: X }`; `range` with one bound only filters."*
  - `SB-6` (03-spec-and-binding.md) and `satisfies_by` (binding.rs): `Nearest { value, min, max }` requires `value` itself to lie inside the declared capability's ends (`same(value, x)` for `One`, `cmin <= value <= cmax` for `Range`, `min(xs) <= value <= max(xs)` for `AnyOf`).
  - `RM-8` (07-radio-model.md) and `nearest_within` (device.rs): rejects `value` outside `grid.min()..=grid.max()` before clamping to `[first, last]`.
  - `RM-8` `the_only` (device.rs): rejects `Range` whenever more than one grid value fits, telling the user to *"ask `nearest` to choose one"*.
- **Concrete scenario**:
  1. **Capability-only `One(v)` key**: Per `RM-6`, a radio declares `radio.timing.min_timed_command_lead_ns = One(5_000_000)`. A Spec author wanting "at most 10 ms" (`max: 10_000_000`) follows `SB-5` and writes `{ "kind": "nearest", "value": 10000000, "max": 10000000 }`. `validate()` calls `satisfies_by` (binding.rs), evaluates `same(10_000_000, 5_000_000) == false`, and refuses the Spec. On any `One(v)` key, `nearest { value: X, max: X }` fails for every `X != v`.
  2. **Configuration `Range`/`AnyOf` key**: Per `RM-8`, an X310 TX stream declares rates `1e6..=200e6` Hz. A Spec author wanting "at least 500 kS/s, lowest supported" (`min: 500_000`) follows `SB-5` and writes `{ "kind": "nearest", "value": 500000, "min": 500000 }`. Both `validate()` (`SB-6`, binding.rs) and `nearest_within()` (`RM-8`, device.rs) refuse it because `500_000 < 1_000_000`. Switching to `{ "kind": "range", "min": 500000 }` passes `validate()` but is refused by `RM-8` `the_only()` (device.rs) because 200 rates satisfy the range. Neither `nearest` nor `range` can express what `min: X` / `max: X` expressed whenever `X` falls outside the device's ends.
- **Smallest repair and what it breaks**:
  - **Option A (honour `SB-5`)**: In `SB-6` (binding.rs) and `RM-8` (device.rs), require `value` to be inside the capability's ends only when unbounded (or when the bound does not open past the device's end — `nearest_within` at device.rs already clamps `asked` to `[first, last]`). *Breaks*: the out-of-range-with-bounds assertions in `sb_06_constraint_match_table` (spec_binding.rs) and `rm_08_nearest_takes_the_grid_value_within_the_bounds_nearest_to_the_asked_one` (channels.rs).
  - **Option B (keep out-of-range `value` refusal)**: Correct `SB-5` (03-spec-and-binding.md) to state that `range { min: X }` / `range { max: X }` replaces `min`/`max` for filtering capability keys, and `nearest { value: X, min: X }` / `nearest { value: X, max: X }` picks a configuration value only when `X` lies within the device's declared range. *Breaks*: no code or tests; drops the migration claim for out-of-range `min`/`max`.
- **Verification**: `VERIFIED`.

---

### F-2 — `schema::document_schemas` (shipped public API) and `schema::check_committed` cannot hold two versions of one document, breaking `OV-12` and `OV-12b`
- **Class**: 3 (The freeze's own rules fail — `check_committed` blocks an allowed `OV-12b` additive version) and 2 (Cannot be repaired after freeze — `schema::document_schemas()` is on the shipped public Kernel API frozen by `OV-23`/`OV-12c`).
- **Severity**: **blocker** — `schema::document_schemas()` (schema.rs) is public outside `#[cfg(feature = "testing")]` and returns `BTreeMap<&'static str, serde_json::Value>` keyed by bare stem without a version. Changing its signature or key format after v4.0 freeze breaks downstream callers, while keeping it as-is prevents it from returning both v1 and v2 schemas once an `OV-12b` additive version is added. Meanwhile `check_committed` (used by all five workspace `schema_freeze` suites) hardcodes `.v1.json`.
- **Evidence**:
  - `OV-12` (00-documents-and-crates.md), `OV-12b` (00-documents-and-crates.md: *"`schema_freeze` holds the files of both versions"*), `OV-22` (00-documents-and-crates.md).
  - Shipped public signature: `pub fn document_schemas() -> BTreeMap<&'static str, serde_json::Value>` (schema.rs; mirrored in ezsdr-radio/src/lib.rs, ezsdr-sim/src/lib.rs, ezsdr-sink/src/lib.rs, ezsdr-server/src/protocol.rs).
  - `freeze.rs` (freeze.rs): `fn file_name(name: &str) -> String { format!("{name}.v1.json") }`.
  - `check_committed` (freeze.rs, freeze.rs): rejects any `*.json` file in `dir` not equal to `format!("{name}.v1.json")`, and refuses to rewrite `.v1.json` once `frozen == true` if shape changed.
  - All five `schema_freeze` callers pass `document_schemas()` into `check_committed`: schema_freeze.rs, radio_model.rs, protocol.rs, sim_vocabulary.rs, sink_vocabulary.rs.
- **Concrete scenario**:
  1. v4.0 freezes (`schema::FROZEN = true`).
  2. In v4.1, an `OV-12b` additive change adds an optional field to `ExperimentSpec` (version 2). Both `schemas/experiment_spec.v1.json` (unchanged) and `schemas/experiment_spec.v2.json` (new) must exist and be verified by `schema_freeze`.
  3. `document_schemas()` cannot hold both versions under the bare key `"experiment_spec"`.
  4. `check_committed` maps every key `name` through `file_name` to `{name}.v1.json`:
     - Keeping `experiment_spec.v1.json` and adding `experiment_spec.v2.json` fails `check_committed` with `experiment_spec.v2.json: no registered document generates it` and `experiment_spec: differs from the committed schema in shape...`.
     - Running `EZSDR_UPDATE_SCHEMAS=1` fails with `experiment_spec: not rewritten: its shape is frozen...` and cannot write `experiment_spec.v2.json`.
     - Changing the map key to `"experiment_spec.v2"` causes `file_name` to emit `experiment_spec.v2.v1.json`.
- **Smallest repair and what it breaks**:
  - Key `document_schemas()` by `(&'static str, u32)` (name and document version, or versioned key `"<name>.v<version>"`) before freeze, and have `check_committed` format `{name}.v{version}.json` so older frozen versions remain verified alongside the new version (and `EZSDR_UPDATE_SCHEMAS=1` writes new `*.v2.json` files while keeping `*.v1.json` shape-immutable).
  - *Breaks*: in-workspace callers of `document_schemas()` and `check_committed()` (the five `schema_freeze` tests, time_model.rs, kernel_surface.rs). All are internal pre-freeze; after freeze, changing `document_schemas()` would break external callers.
- **Verification**: `VERIFIED`.

---

### F-3 — `manifest::BuildInfo` is closed (no `non_exhaustive`, no constructor), contradicting `OV-12c` and its 17 sibling Manifest structs
- **Class**: 2 (Cannot be repaired after the freeze — blocked by `OV-12c`, 00-documents-and-crates.md).
- **Severity**: **blocker** — once v4.0 freezes, `manifest::BuildInfo = {program version revision modified}` in kernel_surface_shapes.txt locks `BuildInfo` as a closed struct. Under `OV-12c`, adding any optional field to a closed struct is a Kernel major, and `ezsdr-server` already constructs it by struct literal in shipped library code.
- **Evidence**:
  - `OV-12c` (00-documents-and-crates.md): *"After the v4.0 freeze a Kernel minor may add a field to a `#[non_exhaustive]` struct, optional and left out by its constructor... A field or a variant anywhere else ... is a major."*
  - manifest.rs: `BuildInfo` (added 2026-12-28) has neither `#[cfg_attr(not(feature = "testing"), non_exhaustive)]` nor `BuildInfo::new(...)`, unlike every other Manifest struct in the same file (`InputRef`, `ArtifactRef`, `ArtifactMark`, `RunSection`, `ChildRecord`, `LinkRecord`, `SpecSection`, `BindingSection`, `ModuleEntry`, `ClocksSection`, `EventsSection`, `TerminationSection`, `PrepareSection`, `Manifest`, `ScheduledCoercions`, `GeneratedWaveformsSection`, `ModuleSection` — all 17 carry `#[cfg_attr(not(feature = "testing"), non_exhaustive)]`).
  - kernel_surface_shapes.txt: `manifest::BuildInfo = {program version revision modified}`.
  - ezsdr-server/src/process.rs: builds `BuildInfo { program, version, revision, modified }` by struct literal in shipped code.
- **Concrete scenario**:
  1. v4.0 freezes. `ezsdr-server` and any downstream embedding runtime construct `BuildInfo { program, version, revision, modified }` directly.
  2. In v4.1, provenance needs an optional field on `run.build` (e.g., `target` triple, build profile, or an embedding program's own version distinct from the server library's `version`).
  3. `OV-12b` allows adding an optional member in `manifest.v2.json`, but `OV-12c` forbids adding the field to `BuildInfo` in a minor because it is closed and constructed by literal outside `testing`.
- **Smallest repair and what it breaks**:
  - Add `#[cfg_attr(not(feature = "testing"), non_exhaustive)]` and `pub fn new(program: String, version: String) -> Self` (defaulting `revision: None, modified: None`) to `BuildInfo`, update ezsdr-server/src/process.rs to use `BuildInfo::new(...)` and assign `revision`/`modified`, and replace the closed line in kernel_surface_shapes.txt with the four open-field lines.
  - *Breaks*: only ezsdr-server/src/process.rs pre-freeze; test builds enable `testing` so existing test literals keep compiling.
- **Verification**: `VERIFIED`.

---

### F-4 — `OV-12c`'s automated guards (`frozen_shapes` and `testing_leaks`) miss breaking Rust API changes and `testing` feature leaks
- **Class**: 3 (The freeze's own rules fail — the named guards of `OV-12c` fail to catch several breaking changes they are documented to guard).
- **Severity**: **later** — both guards live in workspace tests (kernel_surface.rs, governance.rs), not on the frozen public API or schemas, so tightening them after v4.0 freeze breaks no user; however, they should be tightened before the first v4.1 minor so a breaking change cannot slip past CI.
- **Evidence**:
  - `OV-12c` (00-documents-and-crates.md) names `ov_12c_what_a_minor_may_not_change_is_listed` and `ov_12c_no_shipped_build_enables_the_kernel_testing_feature` as its checks.
  - `frozen_shapes` (kernel_surface.rs):
    1. Records only field and variant **names** (`T.f`, `T = {a b}`), never field **types**. Document types are indirectly caught by `schema_freeze`, but every non-document public type (`Assembly`, `PrepareContext`, `AttachedPort`, `Endpoint`, `Factories`, `EventRecord`, `BufferRef`, `DropCarry`, `BurstOpen`, `BurstState`, `BurstStep`, `ScheduleHandle`, `Converted`, `Rescaled`, `Validity`, `RunHandleError`, `RunError`, `SpecError`, `StreamError`, `TimeError`) has no schema, so changing a public field's type passes both `ov_12c` and `schema_freeze`.
    2. Checks no trait methods and no inherent/free function signatures (`ov_23` checks only module-level item names; `ma_06` checks only type categories on the five role traits). Adding a required method to `Provider`/`Executor`/`Sink`/`Link`/`Authority`/`TimeAuthority`/`EventSink`/`DataLink`/`AdmissionCheck`, removing a `pub fn` on a struct, or changing a signature passes every surface check.
    3. At kernel_surface.rs, a `pub struct` without `non_exhaustive` that mixes public and private fields hits neither `if may_grow` nor `else if all(public)`, emitting zero lines and skipping `refusals(...)` as well (so even a `#[cfg(...)]` public field on such a struct is missed).
  - `testing_leaks` (governance.rs):
    1. Line 195 checks `dependency["kind"].is_null()`, missing `[build-dependencies]` (`"kind": "build"`) that enable `ezsdr-kernel/testing`.
    2. Line 200 checks `v.starts_with("ezsdr-kernel") && v.ends_with("/testing")`, missing a renamed optional dependency (`k = { package = "ezsdr-kernel", optional = true }` with feature `x = ["k/testing"]`).
- **Concrete scenario**:
  1. In v4.1, a PR changes `DropCarry.blocks` from `u32` to `u64`, or changes a parameter of `RunHandle::submit`, or adds a required method to `AdmissionCheck`: `ov_12c_what_a_minor_may_not_change_is_listed`, `ov_23`, and `schema_freeze` all pass while breaking downstream Rust crates.
  2. A workspace crate adds `k = { package = "ezsdr-kernel", optional = true }` and `feat = ["k/testing"]`, or adds `ezsdr-kernel = { ..., features = ["testing"] }` under `[build-dependencies]`: `ov_12c_no_shipped_build_enables_the_kernel_testing_feature` passes while unifying `testing` into a shipped build and stripping `non_exhaustive`.
- **Smallest repair and what it breaks**:
  - In `frozen_shapes`: (a) for mixed pub/private structs without `non_exhaustive`, still list every public field and run `refusals`; (b) include normalised field types on non-document types (or all types), and add a signature list (or `cargo-semver-checks` against the v4.0 tag) for public traits and functions.
  - In `testing_leaks`: treat `dependency["kind"] != "dev"` as non-dev (covers both `null` and `"build"`), and resolve renamed dependency names (`dependency["rename"].as_str().unwrap_or("ezsdr-kernel")`) when scanning feature forwarding values.
  - *Breaks*: nothing public; updates `tests/kernel_surface_shapes.txt` if types/signatures are added.
- **Verification**: `VERIFIED`.

---

### F-5 — Normative rules and public Kernel docs still state pre-1225 removed/changed rules (`RS-38`, `MA-25`, `MA-5a`, `Sink::step`, `GapCause`)
- **Class**: 1 (Wrong — normative spec rules contradict other normative rules and the committed code/schemas).
- **Severity**: **later** — the Rust code and committed JSON schemas already enforce the post-1225 rules; fixing normative spec prose and doc comments changes no shape or behaviour (`OV-12` allows annotation-only schema doc updates, though fixing `GapCause`'s doc before freeze avoids a post-freeze `SCHEMA_CHANGELOG.md` entry).
- **Evidence**:
  1. **`RS-38` still lists removed `admission.needs`**: 04-run-and-session.md specifies `admission { matched, needs, rejected, violations, coercions_preview, warnings }`, contradicting withdrawn `SB-36` (03-spec-and-binding.md), `AdmissionResult` (binding.rs), and `schemas/manifest.v1.json` (which forbids unknown fields and has no `needs`).
  2. **`MA-25` and `Sink::step` still describe four execution classes and per-Sink threads**: 05-module-api.md and module_api.rs state *"Every Sink is stepped in the Simulation class and runs on a thread in the other three (MA-30)"*, contradicting `MA-30` (05-module-api.md — only two other classes remain after `HardwareInLoop` removal, and `KC-46` steps Sinks on the coordinator's single data thread in `Hardware`, not on threads of their own). (Explanatory row `T8` in 01-time-model.md also still says *"in the other three"*.)
  3. **`MA-5a` still cites "SB-26's four"**: 05-module-api.md states *"the Kernel still reads only SB-26's four"*, contradicting `SB-26` (03-spec-and-binding.md) and `SB-31` (03-spec-and-binding.md), which now define three sections (`ezsdr.time`, `ezsdr.arm_order`, `ezsdr.events`) and explicitly refuse `ezsdr.rf_path`.
  4. **`GapCause` doc contradicts `OV-12c` `#[non_exhaustive]`**: continuity.rs (which is emitted as `description` in `schemas/gap.v1.json` and `schemas/continuity_map.v1.json`) still states *"A closed, derived set (SC-31, decision S16)"* directly above `#[non_exhaustive] pub enum GapCause`.
- **Concrete scenario**:
  - A third-party Manifest reader implemented from `RS-38` expects `admission.needs` and fails or misreports missing data on every real v4.0 Manifest.
  - A third-party Sink author reading `MA-25` / `Sink::step` assumes their Sink runs on its own thread in `Hardware` and blocks inside `step`, stalling the coordinator's data thread (`KC-46`).
  - A Module author reading `GapCause`'s Rust/schema doc expects a closed enum and is surprised when `#[non_exhaustive]` requires a wildcard arm and a minor can add a variant under `OV-12c`.
- **Smallest repair and what it breaks**:
  - Remove `needs,` from `RS-38`; update `MA-25`, `Sink::step`'s doc, and `T8` to match `MA-30`/`KC-46` (three classes; stepped in `Simulation` and on the coordinator's data thread in `Hardware`); update `MA-5a` from "four" to "three"; update `GapCause`'s doc comment (and regenerate `schemas/gap.v1.json` and `schemas/continuity_map.v1.json` pre-freeze).
  - *Breaks*: nothing (annotation-only diff in two schemas for `GapCause`).
- **Verification**: `VERIFIED`.

---

## Verdict

**NOT READY** for v4.0 freeze.

Blockers to resolve before setting `schema::FROZEN = true`:
1. **F-1** (Class 1): Reconcile `SB-5` with `SB-6` and `RM-8` on `Constraint::Nearest` (what `min: X` / `max: X` asked).
2. **F-2** (Class 3 & 2): Make shipped `schema::document_schemas()` version-aware and update `schema::check_committed` so `OV-12`/`OV-12b` can hold both `*.v1.json` and `*.v2.json`.
3. **F-3** (Class 2): Make `manifest::BuildInfo` `#[cfg_attr(not(feature = "testing"), non_exhaustive)]` with a `BuildInfo::new` constructor (matching the 17 sibling Manifest structs).

---

## What Was Checked and Found Sound

- **Omitted marks & `ArtifactMark.more` (`RS-30`, `KC-42`)**: coordinator/omitted_marks.rs and coordinator/ending.rs handle partial ends on the exact clock, exclusive end boundaries, `i64::MIN..=i64::MAX`, 64-kind cap, bucket coarsening, and `skip_serializing_if = "std::ops::Not::not"` on `more`.
- **`emit_refusal` & configuration restoration (`KC-27`, `MA-14`, Plan 40)**: coordinator/configuration.rs, coordinator/admission.rs, and event.rs read `finished()` once in `fold`, keep lock order (`configuration` -> `Queue.state`), restore configuration before enqueuing even if the event is omitted, and route Action refusals through `emit_refusal` in `MockRadio`, `UhdRadio`, and `NativeExecutor` while `CaptureSink` keeps `emit_answer` per `KC-27`.
- **`InputRef` / `ArtifactRef` split & `channels`/`contract` (`RS-44`, `RS-44a`, `KC-9`, `KC-24` step 7)**: coordinator/pipeline.rs captures `shared.declared` before Session ingest mutates `run.inputs`; Session ingest clears `channels`/`contract` on `Manifest.inputs` and Session bursts while Module bursts inherit declared values; `python/ezsdr/session.py` sets `channels` and `contract: "ezsdr.stream.cf32"` cleanly.
- **`Command.ns` == Vocabulary `id` (`SB-16`, `KC-24` step 3b, `B11`, `A2`)**: Consistent across `validate`, `plan`, `session::compile`, and `KC-24` step 3b; `sink.capture`, `sink.cancel`, and `radio.start_rx` declare `CompileRule::Command {}`; `operation_hint` is wired on both validate and admission.
- **`ezsdr.arm_order` & `arm_after` removal (`SB-39`, `RS-25a`, `A19`)**: plan/compile.rs and binding.rs (`for_child_run`) treat `ezsdr.arm_order` as sole source, group instances together, refuse extra members and intra-instance cycles, and strip Island edges for child runs; no stale `arm_after` remains in specs, schemas, code, or Python.
- **Ordered `LinkDescriptor.connects` (`MA-28`, `MA-39`, `HD-4`, `A8`)**: plan/islands.rs checks ordered `(producer, consumer)` pairs for both graph links and output feeds; ezsdr-link-host/src/lib.rs declares `[(HOST_MEMORY, HOST_MEMORY)]`.
- **`ModuleReq` / `ProfileReq` & numeric selector equality (`SB-3`, `KC-4`, `RS-25a`, `A7`, `A36`, `A37`)**: plan/validation.rs, session/implicit.rs, and coordinator/pipeline.rs share exact numeric selector normalization (`1 == 1.0`, safe across `-0.0`, `±2^63`, `1e100`), and all four Modules' `from_binding` use `ModuleReq::resolve_own`.
- **`Sink::stop` `StopOutcome` (`MA-26`, `A4`)**: coordinator/ending.rs keeps and marks finished artifacts even when `failure` is `Some` and when called from step 4 (`RestoreBaseline` fallback).
- **Hot-path event decoders (`RS-32d`, `A25`)**: Kernel kinds and `radio.RX_OVERFLOW` register decoders by owner; undecodable bytes become `{"undecoded": [...]}`; Python `_event_warnings` reads the named JSON objects cleanly.
- **`SampleBlock::host_bytes` (`SC-8`, `A15`) & `BurstTracker` `u64` widening (`SC-28`)**: stream/block.rs slices to `channels * len * bytes_per_sample`; stream/burst.rs and callers (`ezsdr-mock-radio`, `ezsdr-radio-uhd`) have no remaining `u32` truncation on burst sample/block counts.
- **Committed JSON Schemas & `strip_annotations` (`OV-12`)**: All 66 `schemas/**/*.json` files contain zero stale references (`HardwareInLoop`, `rf_path`, `arm_after`, `needs`, `min`/`max` constraint kinds, `PROCESSOR_DEADLINE_MISS`); `schema::strip_annotations` preserves user keys named `description`/`title` inside `default`/`const`/`enum`/`examples`; all post-1225 optional fields on Kernel structs carry `skip_serializing_if`.
- **Dead/unread public Kernel members**: Scanned every field and variant in kernel_surface_shapes.txt across all crates; no orphaned member left behind by post-1225 removals (`IslandDecl.{affinity,rt_policy}` and `RtPolicy` are intentionally kept and refused by `KC-2a` for `OV-12a` lifting).

---

## What Was Not Read / Risks

- **Skipped / not read in full**: No builds, tests, or `rules.py` were executed (read-only mandate); `crates/ezsdr-mock-radio`, `crates/ezsdr-radio-uhd`, `crates/ezsdr-sim-engine`, `crates/ezsdr-sink-capture`, and `python/` were searched by targeted pattern and sampled at every post-1225 integration boundary rather than read line-by-line; `design/08`, `09`, `11`–`13`, `15`, `17`, `18` and `design/vision/*.md` were scanned for stale terms and cross-references rather than read end-to-end; test bodies in `crates/ezsdr-kernel/tests/` were inspected selectively around changed rules rather than in full.
- **Residual risk**: Because no compilation or test suite ran, runtime-only regressions inside `ezsdr-radio-uhd` / `ezsdr-mock-radio` internals or untested interaction paths outside the post-1225 diff boundary could exist outside this review's scope.
