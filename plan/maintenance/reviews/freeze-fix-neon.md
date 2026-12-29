### Pre-code hypotheses (failure modes checked)

Before reading `change.diff`, the repairs and "left" rows were checked against: (1) `schema::check_types` refusing valid documents or missing invalid ones across all hand-written `Deserialize`, `serde(default)`, `with`, `from`/`into`, `untagged`, and `prefixItems` types under the four documents; (2) `ValueVisitor` changing acceptance/rejection on `i64`/`u64`/`f64`/`-0.0`/nested/tagged-enum inputs, and `_check_integers` handling `bool`, `dict` keys, and `2^63..2^64-1`; (3) `ecmascript_number` changing hashes on non-ties or power-of-two narrower-half boundaries; (4) `submit` lock release and round/settle timing on refused entries, `ClockRegistry` lock hold/re-entrancy, `AdmissionCheckRegistry` caching `section`/`stages` at registration, `hot_payload` panic containment, `Action::Abort { message }` propagation, `BuildInfo` non-exhaustive callers, and inverted `CapabilityValue::Range`; (5) whether any "left" row (FR-03, FR-09, L-4/F-2) forces a Kernel major later; (6) `kernel_surface.rs` `signatures()` missing public surface items/changes and tests that pass without their repair; (7) cross-spec contradictions.

---

### Major findings

1. **`kernel_surface_signatures.txt` does not record `pub use` re-exports** — **VERIFIED**
   - Location: kernel_surface.rs, design/00-documents-and-crates.md
   - Scenario: Most items in `time`, `stream`, `plan`, `session`, and `run` are defined in private submodules (`mod point;`, `mod block;`, `mod machine;`, etc.) and exposed only through `pub use` (time/mod.rs, stream/mod.rs, plan.rs, session.rs, run.rs, manifest.rs). `signatures()` has no `syn::Item::Use` arm, and `kernel_surface_allow.txt` / `kernel_surface_shapes.txt` key items by their defining private module (`time::point::TimePoint`). Removing `pub use point::TimePoint;` or renaming it `as Instant` breaks external callers of `ezsdr_kernel::time::TimePoint`, yet all three surface tests (`ov_23_*`, `ov_12c_*`) still pass.
   - Smallest fix: Add a `syn::Item::Use(u) if public(&u.vis) && !is_testing_gated(&u.attrs)` arm to `signatures()` that flattens each exported `(exported_path, target)` leaf (including renames) and records one line per shipped re-export, then regenerate `kernel_surface_signatures.txt` and add a fixture case to `ov_12c_the_signatures_see_a_change_of_type`.

2. **`kernel_surface_signatures.txt` misses macro-generated trait impls (`Display` for `Ident`, `Namespace`, `Key`)** — **VERIFIED**
   - Location: spec.rs, kernel_surface.rs, kernel_surface.rs, design/00-documents-and-crates.md
   - Scenario: `display_newtype!(Ident, Namespace, Key)` emits `impl fmt::Display` for `Ident`, `Namespace`, and `Key`. `walk_items` only forbids `pub` inside macro bodies (trait impls carry no `pub`), and `signatures()` ignores `syn::Item::Macro`. None of the three `Display` impls appear in kernel_surface_signatures.txt. Removing `Ident` from the macro (or deleting the macro call) is a Kernel major that `ov_12c_what_outside_code_compiles_against_is_listed` misses.
   - Smallest fix: Write out the three `impl fmt::Display` blocks directly in spec.rs (as id.rs already does for the same reason), and also forbid `impl` tokens in `walk_items`'s `syn::Item::Macro` check so future macros cannot hide trait impls.

3. **`kernel_surface_signatures.txt` drops associated types and associated consts in trait `impl` blocks** — **VERIFIED**
   - Location: kernel_surface.rs, spec.rs, stream/block.rs
   - Scenario: When `i.trait_` is `Some`, `signatures()` emits only `impl<...> Trait for SelfTy` and `continue`s without visiting `i.items`. As a result, `TryFrom<f64>::Error = ()` on `Scalar` and `Value` (kernel_surface_signatures.txt) and `BitOr::Output = BlockFlags` on `BlockFlags` (kernel_surface_signatures.txt) are absent. Changing `type Error = ()` or `type Output = BlockFlags` is a Kernel major that passes `ov_12c_what_outside_code_compiles_against_is_listed`.
   - Smallest fix: In the `if let Some((path, _)) = &i.trait_` branch, emit `ImplItem::Type` (`type Name = Ty`) and `ImplItem::Const` (`const Name: Ty`) lines before continuing, and add a fixture case to `ov_12c_the_signatures_see_a_change_of_type`.

4. **Normative rule `MA-13` still says `StopCause` is on `Action::Abort`, contradicting `RS-49` and `KC-24`** — **VERIFIED**
   - Location: design/05-module-api.md
   - Scenario: `MA-13` states: *"the mode is what reaches each Provider (RS-9), while the `StopCause` stays on `Action::Abort` and in the Termination record."* This directly contradicts the repaired `Action::Abort { message: String }` (event.rs, `RS-49` in design/04-run-and-session.md, `KC-24` in design/06-kernel-coordinator.md) and would be frozen into spec 05.
   - Smallest fix: Change `while the StopCause stays on Action::Abort and in the Termination record` in `MA-13` to `while the StopCause stays in the Termination record (Action::Abort carries only a message, RS-49)` and note `MA-13` in spec 05's `Changes` row.

---

### Minor findings

1. **Private `wire::SampleClockRecord` impls leak into `kernel_surface_signatures.txt`, and `signatures()` skips several minor Rust forms** — **VERIFIED**
   - Location: kernel_surface.rs, kernel_surface_signatures.txt, kernel_surface_signatures.txt
   - Scenario: (a) Matching `Item::Impl` by unqualified last segment (`names.contains`) pulls the private `mod wire` `From` impls for `wire::SampleClockRecord` into `kernel_surface_signatures.txt` because its unqualified name matches public `SampleClockRecord`. (b) `signatures()` also omits `t.safety` (`unsafe trait`), `i.safety` (`unsafe impl`), negative `!Trait`, non-`Type::Path` `self_ty` (`impl Trait for &T` / `Box<T>`), `!is_testing_gated(&c.attrs)` on `ImplItem::Const` (line 1342), and `#[cfg(test)]` filtering on inline `Item::Mod` (line 1347). None affects a current shipped public item in `ezsdr-kernel` (`#![forbid(unsafe_code)]`, no shipped non-path impl or testing-gated inherent const exists today).
   - Smallest fix: Skip `#[cfg(test)]` and private inline modules whose items are not in `surface` (or qualify `self_ty` against `inline`), check `!is_testing_gated(&c.attrs)` on `ImplItem::Const`, and include `t.safety` / `i.safety` / non-path `self_ty` formatting.

2. **`design/16-easy-api.md` `EA-2` was not updated despite `SB-4` and `## Changes` citing it** — **VERIFIED**
   - Location: design/16-easy-api.md, design/16-easy-api.md, design/03-spec-and-binding.md
   - Scenario: `SB-4` says `(the Python client does, EA-2)` and spec 16's `Changes` table logs `EA-2 ... the client refuses an integer outside 64 bits`, but `EA-2` itself never mentions refusing integers outside `-2^63, 2^64)`.
   - Smallest fix: Add one sentence to `EA-2` stating that the Python client refuses an integer below `-2^63` or from `2^64` upward before encoding the header (`SB-4`), citing `test_bad_arguments_raise_before_any_server_starts`.

3. **Decision `S1` in spec 02 still makes the refuted widening claim** — **VERIFIED**
   - Location: [design/02-stream-contract.md
   - Scenario: `stream/block.rs` was repaired (Fable L-2) to say widening keeps `from_bits`/`bits` for the first 64/16 bits and adds new functions beside them, because `from_bits`/`bits` expose `u64`/`u16` publicly. Decision `S1` in spec 02 still states that keeping the inner field private makes widening a non-breaking in-memory change.
   - Smallest fix: Update `S1`'s "Ceiling / upgrade path" cell to match stream/block.rs.

4. **`schema::misfit` picks the longest byte pointer in `oneOf`/`anyOf`, reporting `/kind` instead of shorter failing fields** — **VERIFIED**
   - Location: schema.rs, schema.rs
   - Scenario: `max_by_key(|(at, _)| at.len())` compares byte lengths rather than depth or whether `const` matched. For a tagged union with an invalid field name shorter than `"kind"` (e.g. `Constraint::Range { min: [] }` where `"/min".len() == 4 < "/kind".len() == 5`, or the unit test's `"/x"` vs `"/kind"`), refusal still occurs, but the error message blames `/kind is not "<other variant>"` instead of `/min` (or `/x`).
   - Smallest fix: Rank non-`const` failures ahead of `const` mismatches (or sort by `(at.bytes().filter(|&b| b == b'/').count(), !is_const_mismatch)`).

5. **Two test coverage gaps in the new tests** — **VERIFIED**
   - Location: spec_binding.rs, coordinator.rs
   - Scenario:
     - In `sb_09_a_document_has_the_types_its_schema_gives` (lines 238–241), the comment says `range`'s `max` holds no list, but the assertion only checks `ExperimentSpec::from_json` accepts `{ "kind": "eq", "value": 2 }`, which passes without `check_types` or `const` checking (the `const` check is covered separately by `schema.rs`'s `ov_10_the_alternative_with_the_documents_own_word_is_judged`).
     - In `kc_28_a_refused_entry_settles_an_end_requested_before_it`, `disconnect_signal()` already sets `shared.end`, so `run.settle()` cleans up even if `stepping::round` were skipped on a refused entry.
   - Smallest fix: Fix or remove the mismatched comment/check in `spec_binding.rs:238-241` (or pass a `range` with `max: []` and assert `is_err()`), and in `coordinator.rs:2397` also check that a queued policy-stopping event (or stepped Provider work) is drained by `round` on a refused entry.

---

### Verification of the remaining repairs and "left" decisions

- **`schema::check_types`** (schema.rs): Verified against all four generated schemas (`experiment_spec.v1.json`, `binding_profile.v1.json`, `session_spec.v1.json`, `manifest.v1.json`) and all 17 hand-written `Deserialize` types, `#[serde(default)]`, `#[serde(from/into)]`, `#[serde(untagged)]`, and `prefixItems` (`ExecutionPlan.deps`, `Vec<(Ident, Ident)>`). No valid document accepted by `serde_json::from_value` is falsely refused, and `lengthen_feeds` (ezsdr-server/src/lib.rs) always runs after `BindingProfile::from_json`.
- **`Value`/`Scalar` reader & Python `_check_integers`** (spec.rs, _client.py): `ValueVisitor` preserves existing behaviour on `bool`, `i64` (including `i64::MIN`), `u64 <= i64::MAX`, finite `f64` (including `-0.0`), `str`, `seq`, `map`, and internally tagged `ContentDeserializer`, while refusing `u64 > i64::MAX`. `_check_integers` runs in `encode_header` on every request path and refuses `node < -2^63` or `node >= 2^64` while keeping `2^63..2^64-1` usable for `u64` fields (e.g. `sim.seed`).
- **`ecmascript_number`** (hash.rs): Verified mathematically: `format!("{:.places$e}", x.abs())` selects the unique closest `k`-digit decimal with ties to even; `even.parse() == Ok(x.abs())` guards the asymmetric power-of-two narrower-half case (where the remaining `k`-digit decimal in the rounding interval is unique, so `shortest` stands). No non-tie hash changes.
- **`submit`**, **`ClockRegistry`**, **`AdmissionCheckRegistry`**, **`EventCollector::hot_payload`**, **`Action::Abort`**, **`BuildInfo`**, **inverted `CapabilityValue::Range`**, **`SC-29a`**, **`SB-5`**, **`testing_leaks`**: All verified sound in code; `admit_entry` releases all locks on every return path before `round`/`settle`; `ClockRegistry::register_record` and `snapshot` hold one lock with no external callbacks; `BuildInfo::new` is used by `ezsdr-server/src/process.rs`; `testing_leaks` catches normal, build, and renamed `ezsdr-kernel` dependencies and forwarded features.
- **The three "left" rows**: All three are justified and force no Kernel major later — **VERIFIED**:
  - FR-03 (`EventCollector::snapshot_inner` calling `hot_payload` under `ring`/`control` locks): purely internal locking; `RS-32d` already forbids decoders from waiting, so moving decoding out of the locks later breaks no contract.
  - FR-09 (`ClockRelation::convert` drift rounding at `|delta_t * drift| >= 2^52`): internal numerical precision of `convert`; no public type or schema changes.
  - L-4/F-2 (`schema::freeze::file_name` knowing only `*.v1.json`): `check_committed` and `FROZEN` are `#[cfg(feature = "testing")]`-only, and `document_schemas() -> BTreeMap<&'static str, Value>` can add versioned keys (e.g. `"experiment_spec.v2"`) alongside v1 keys without changing any public signature.
- **Mutation rows `FZR-1`..`FZR-14`**: All 14 mutants were traced against their paired tests; each test fails when its mutant is applied.

---

**Verdict: FAIL** (4 major findings: three real public-surface gaps in `kernel_surface.rs` `signatures()`/`kernel_surface_signatures.txt` and one normative contradiction in `design/05-module-api.md` `MA-13`).

**What was not checked:** Read-only review — no builds, `cargo test`, `unittest`, `rules.py`, or mutation runs were executed; the 4,000,000-number V8 parity test and `cargo-semver-checks` numbers cited in `freeze-dispositions.md` were not re-run.
