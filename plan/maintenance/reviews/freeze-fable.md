# Freeze review of the Ez-SDR v4 Kernel — reviewer: Fable

Status: COMPLETE (2026-12-29). Read-only review; nothing was built or run.

## 0. Failure scenarios written before reading the specs' defences

S1  validate: a Spec/Binding with an integer at the edge of u64/i64, or a rational with zero/negative denominator, or rate that overflows on tick conversion -> panic or wrap instead of refusal.
S2  validate: a document one minor newer than the reader (unknown member / unknown enum value) -> silently reinterpreted, or refused although OV-12 allows the addition.
S3  validate: an older document lacking a member that a later minor added -> default differs from what the old writer meant.
S4  arm: one Module refuses/fails prepare after others have armed -> the armed ones are never released; the Run sticks in a state with no exit.
S5  run: a Module panics inside a Kernel callback -> lock poisoned, the Run can never be stopped or recorded.
S6  run: a Module never returns from a step/stop -> stop() hangs forever; no deadline on the control path.
S7  stop vs abort racing from two origins (user stop + device lost) -> two terminal states, double cleanup, or the cause of the first lost.
S8  stop repeated / stop after end / late answer to an already-finished action -> panic, or a second terminal record.
S9  child Run: parent ends while child is running, or child fails -> parent's record says success; orphan child keeps hardware.
S10 device lost during arm (before RUN) -> state machine has no edge; cleanup skipped.
S11 full record: the action log / event record reaches its cap -> silently drops, blocks the real-time path, or drops the terminal record.
S12 late or repeated answer: an admission answer arriving twice or after the deadline -> action applied twice.
S13 time: TimePoint arithmetic across ClockDomains or across a rate change; tick overflow at long runs with high rate; rounding direction not specified.
S14 stream: a gap/time jump at block boundary; continuity checker accepts a backward jump or a zero-length block; per-channel validity lost.
S15 burst: END_OF_BURST without START, START twice, discontinuity in burst, burst cancelled by end of Run -> accepted or mis-recorded.
S16 hash: the canonical hash of a document depends on member order, float formatting, or absent-vs-default members -> same document two hashes, or freeze guard misses a change.
S17 freeze guards: schema_freeze compares only hashes of files listed in a table -> a new schema file or a changed Rust type with no schema escapes; kernel_surface misses trait default methods, enum non_exhaustive, or generic bounds.
S18 OV-12x: "adding an optional member / enum value is minor" breaks an existing strict reader (deny_unknown_fields, exhaustive match) -> an allowed change breaks old clients.
S19 public traits for Modules: adding a required method later is breaking; missing a parameter (e.g. deadline, cause) that cannot be added in a minor.
S20 ids: identifiers accept strings that collide after normalisation, or empty, or reserved namespace -> two things same identity.


## 1. Verdict

**NOT READY — one blocker (B-1), small.** It is a decision more than a defect: either repair is a few lines, but neither can be made in a minor after the freeze. Everything else found can wait (4 later findings).

Paths below are relative to the root.

## 2. Blocker

### B-1 An integer written outside the signed 64-bit range is silently taken as a float

- **Class:** 2 (cannot be repaired after the freeze), with a class 1 element (code differs from OV-13).
- **Severity:** blocker.
- **Evidence:** `crates/ezsdr-kernel/src/spec.rs:173-184` (`Scalar` is `#[serde(untagged)]`: `Bool`, `Int(i64)`, `Num(Finite)`, `Str`); `spec.rs:160-164` (`Finite` reads any JSON number through `f64`); `schemas/experiment_spec.v1.json:852-871` (the same `anyOf`). Rules: OV-13 (`design/00-documents-and-crates.md:48`, "An integer is told from a float by the JSON number's own form"), SB-4 (`design/03-spec-and-binding.md:151`, states no integer range), OV-15a (the integer profile exists so that a large integer is not routed through a double). `KNOWN_LIMITATIONS.md` has no entry for it.
- **Scenario:**
  1. A client writes a component parameter, an `ext.` key or a `Command`'s `params` value as `18446744073709551615` (for example a random 64-bit seed or a mask; Python's `json.dumps` writes any int in integer form). Half of all random u64 values are at or above 2^63.
  2. `Scalar`'s untagged read tries `Int(i64)`, which refuses the value, then `Num(Finite)`, which accepts it as `1.8446744073709552e19`.
  3. No stage refuses: a component's parameter and an `ext.` key have no `KeyDecl` (`plan/validation.rs:450-471`), and a `Num` key accepts it by kind.
  4. The Module receives a float that is not the number written; the Spec hash and the Manifest record `18446744073709552000`. Nothing warns.
  5. The same digits inside `environment` (a `serde_json::Value`) stay exact (`hash.rs:203`), so one document family treats one spelling two ways. `ezsdr-sim` already guards its own seed against this (`crates/ezsdr-sim/src/lib.rs:107-118`, 0..=2^53); the Kernel's `Value` positions do not.
  - A negative integer below -2^63, and any integer above 2^64, behave the same way (there `serde_json` itself has already made a float).
- **Why the freeze blocks the repair:** refusing such a number later is "a narrower range" (OV-12b: not additive, a Kernel major). Reading it exactly later (a wider `Int`) gives "the same form another meaning" (OV-12b: also not additive).
- **Smallest repair (choose one before the freeze):**
  - (a) Refuse it: a hand-written `Deserialize` for `Scalar` whose `visit_u64` refuses a value above `i64::MAX`, with a sentence in SB-4 giving the range. Breaks only documents that today are silently rounded. Integers above 2^64 cannot be told from floats without `serde_json`'s `arbitrary_precision`; SB-4 should say so.
  - (b) Keep the behaviour and say so: one sentence in OV-13 and SB-4 ("an integer-form number outside the signed 64-bit range is a `num`") and a `KNOWN_LIMITATIONS.md` entry. Breaks nothing, costs no code.
  - Recommendation: (a). A silent change of a seed is the kind of quiet wrong result the freeze review is meant to stop, and (a) is the only option that disappears at the freeze.
- **Status:** INFERRED from serde's untagged and numeric visitor behaviour and from reading the code path; not executed (no builds allowed).

## 3. Later findings (4)

### L-1 No rule and no guard cover a changed signature or a new required trait method

- **Class:** 3. **Severity:** later — adding a rule sentence and a guard after the freeze breaks nobody, and in-tree Modules catch most signature changes at compile time. Best done with the freeze commit: it is the one promise a Module author outside this tree cannot check.
- **Evidence:** OV-12c (`design/00-documents-and-crates.md:47`) names only struct fields and enum variants. `crates/ezsdr-kernel/tests/kernel_surface.rs:1175-1215` (`frozen_shapes`) lists field and variant **names**; `tests/kernel_surface_allow.txt` lists item names. Neither holds a type, a function signature or a trait's method list. No rule in `design/00` or `design/05` says what a minor may do to a trait (search for "provided method", "required method", "signature" finds only MA-6/MA-16's walks, which check what a signature names, not that it stays).
- **Scenario:** a v4.1 change adds a required method to `Provider` (or `TimeAuthority`, `DataLink`, `EventSink`, `ActionSubmitter`, `WaveformKeeper`, `AdmissionCheck`, `HostClock`), or changes `PrepareReport::new`'s arguments, or a public field's type. The same commit fixes the in-tree Modules, `kernel_surface`, `schema_freeze` and the shapes list all pass, and every Module outside the tree stops compiling. Conversely, nothing says the safe form (a provided method with a default, as `submit_generated` already is) is allowed in a minor.
- **Smallest repair:** one sentence in OV-12c ("a minor may add a trait method only with a default body, and changes no public signature or field type"), and one more kind of line in `kernel_surface_shapes.txt`: each public trait's required-method names and each public `fn`'s rendered signature. Breaks nothing.
- **Status:** VERIFIED (rule text and guard code read).

### L-2 `ChannelMask` and `BlockFlags` promise a widening that their public signatures do not allow

- **Class:** 2 (a misleading promise). **Severity:** later — the repair is additive (new accessors), and 7 flag bits and the 64-channel ceiling are enough for v4.0.
- **Evidence:** `crates/ezsdr-kernel/src/stream/block.rs:27-33` and `:59-66` say the crate-private field makes widening "no public-API break"; `block.rs:39,44` (`from_bits(u64)`, `bits() -> u64`) and `:72,77` (`from_bits(u16)`, `bits() -> u16`) are public and fix the width. SC-14, decision S1.
- **Scenario:** a later phase needs a 65th channel or a 17th flag; widening the field changes `bits()`'s return type, which is a break, or leaves `bits()` truncating.
- **Smallest repair:** correct the two doc comments now (a description, free after the freeze too); when widening, add wide accessors and keep the old ones.
- **Status:** VERIFIED.

### L-3 A Module's `Abort` may name any `StopCause`, including the client's

- **Class:** 2 (meaning that cannot be narrowed later); a false record only if a Module misuses it. **Severity:** later — no honest Module does it, and the code does what KC-24 says.
- **Evidence:** `crates/ezsdr-kernel/src/coordinator/pipeline.rs:1339-1346` requests `Stopped { cause }` with whatever cause the Module gave; `run.rs:57-72` (`StopCause`: `Client`, `ClientDisconnect`, `Policy { event }`, `Abort { message }`); KC-24 (`design/06-kernel-coordinator.md`, "requests the end `Stopped { cause }` in `abort` mode"); `ending.rs:286` treats a `Policy` cause as a Policy reaction for `also`.
- **Scenario:** an Executor submits `Action::Abort { cause: StopCause::Client {} }`; the Manifest's termination reads "stopped by the client", in abort mode, with no trace that a Module ended the Run (RS-15: the Abort is not logged).
- **Smallest repair:** refuse (or rewrite to `Abort { message }`) any cause but `StopCause::Abort` from a Module. `Action` is a document (RS-49), so after the freeze this is a narrower range (OV-12b, major); before it, it breaks only a Module that forges a cause.
- **Status:** VERIFIED in code; that any Module does this is INFERRED (none in the tree was checked).

### L-4 The schema tooling knows only `*.v1.json`

- **Class:** 3 (a guard that would block an allowed change). **Severity:** later — the tooling is behind the `testing` feature, outside the promise, and can be extended when the first `v2` is written.
- **Evidence:** `crates/ezsdr-kernel/src/schema/freeze.rs` (`file_name` builds `<name>.v1.json`; `document_schemas()` is keyed by name with no version); OV-12 and OV-12b require a changed shape to be a new file `*.v2.json` read beside the old one; `spec.rs:1031` accepts version 1 only.
- **Scenario:** the first additive document version after the freeze adds `experiment_spec.v2.json`; `ov_22_schema_freeze` reports it as a file no registered document generates, and there is no place to register two versions of one type.
- **Smallest repair:** none needed before the freeze; key `document_schemas()` by `(name, version)` when the first `v2` is written.
- **Status:** VERIFIED for `file_name`; the rest INFERRED from the tool's shape.

## 4. Candidates checked and dropped

- Gap and burst flags only on `ezsdr.stream.*` contracts (`stream/block.rs:267`): this is SC-33 as written; lifting it later fits OV-12a.
- An admission check runs only when its section is present (`binding.rs:474-491`): SB-30 as written; whether a section is required is the Vocabulary's rule.
- `TimeAuthority::wait_until` has no cancel: the Kernel never calls it on its own threads (only `ConsumerTime` forwards it).
- `Sink::step`'s doc comment says "the other three" classes (`module_api.rs:1478`): stale wording, a description, correctable at any time.
- `start()` is not bounded as `prepare` and `arm` are (KC-12a, `pipeline.rs:949-978`): as specified; turning a hang into a failure later is allowed.
- The control event queue and the Session log are unbounded: accepted behaviour (RS-36, KL-48 covers what is delivered).
- Closed structs and enums in `kernel_surface_shapes.txt` (`Action`, `Termination`, `RunState`, `StepOutcome`, `StopOutcome`, `Event`, `ExecutionClass`, …): deliberate (RS-48 and the list's own header); no concrete needed repair found blocked.
- `RunHandle::effective()` still shows an update that step 1 discarded: KC-27 says the configuration holds queued updates; the ids are in `termination.undelivered`.

## 5. Checked and found sound

- **Hash and numbers:** canonical JSON, key order, the integer profile, non-finite refusal (`hash.rs`); `Rational`, `TimePoint`, conversion, rescale and duration comparison use checked arithmetic throughout; SB-6's exact `Int`/`Num` comparison.
- **Time:** `ClockRegistry` id allocation and caps, `ClockRelation` shape checks, sample-clock records.
- **Stream:** `SampleBlock::new` invariants and direction rules, `BurstTracker` (an error never consumes state), `ContinuityBuilder` carries and first-block cases, `DataLink` policies.
- **Compile pipeline (`plan/*`):** binding model and name collisions, matching and the single `coerce` call, stray/false/no-change coercions, `plan()` re-running validate's checks, Island admission, arm order and cycles, `collect_prepare` (missing reports, kinds, narrowing, preview agreement).
- **Coordinator:** partial arm and prepare failure clean up only what was prepared; a panicking Module is contained at every call read (`contain`/`contain_all`), and poisoned locks are tolerated; a hanging `prepare`/`arm`/cleanup step is abandoned by deadline and the Manifest still written; first-end wins and later ends go to `also` exactly once; admission, dispatch and the freeze are serialised by the admission lock with the freeze gate taken first; ids of undelivered Actions are recorded; the event cut is one snapshot under the `delivered` lock and idempotent; the keep record's counters cannot underflow because each `KeptWaveform` answers once; child Runs; `advance_to`/`wait_for`/`run_until_end` against KC-29.
- **Run and Manifest:** the `RunState` table, the seven cleanup steps and per-step deadlines, `Manifest::seal` (hash excluded and restored on failure).
- **Freeze guards:** `schema_freeze` both directions, `drift` telling shape from annotation, `FROZEN` refusing a shape rewrite; the shapes list for fields and variants, and its `!` refusals.

## 6. Not read, or read only in part

- `crates/ezsdr-kernel/src/event.rs` test module (lines 1562-2063): headings only. Test modules inside other source files: skimmed.
- `crates/ezsdr-kernel/src/coordinator/omitted_marks.rs` tests (from line 214) and the last few lines of `record.rs` (62 lines).
- `crates/ezsdr-kernel/tests/`: only `schema_freeze.rs`, parts of `kernel_surface.rs` (lines 1-140, 1146-1270), and the two lists. The behaviour tests (`coordinator.rs`, `device_paced.rs`, `spec_binding.rs`, …) were not read.
- Specs `design/01`…`design/06`: only the rules cited above and those met while checking candidates (SB-4, SB-6, SC-2, SC-33, RS-3/9/10/15/48/49, MA-8/13/14a/46, KC-12a/18/23/24/24a/25/27/29). `design/00` was read in full. No spec was read end to end apart from it.
- `schemas/*.json`: only `Scalar` in `experiment_spec.v1.json`.
- `KNOWN_LIMITATIONS.md`: headings and a search for integer range, not every entry.
- Other crates: only the greps cited (`ezsdr-sim` seed).
- `plan/maintenance/reviews/prefreeze-findings.md` and every other earlier review: not opened, as instructed.
- Nothing was compiled or run, so every statement about behaviour rests on reading.
