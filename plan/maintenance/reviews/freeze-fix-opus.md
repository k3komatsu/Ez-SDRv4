# Freeze repairs: independent review (Opus)

## Ways each repair could go wrong (written before reading the diff)

1. Type check: refuses what a hand-written Deserialize accepts (string shorthands, null, integer-valued floats 1.0, aliases, untagged); $ref/anyOf/oneOf not followed so lists still pass; unknown fields; ExtVariant fallthrough; wrong message replaces a better one; a reader bypasses it.
2. Integers: u64 above i64 refused where a u64 field needs it; i128 path; nested in lists/objects; -0; negative floor; a path (typed action, TOML, msgpack) that bypasses the reader; Python bool/numpy ints.
3. Tie break: changes hashes other than ties; exponent-boundary; subnormals.
4. Decoder panic: lost order, double accounting, loop on the same bytes, poisoned lock.
5. Check panic: caught at one stage only; reservation/lease leak; not UnwindSafe; the check read once vs per call.
6. Domain end/record: lock-order inversion; end twice; snapshot differs from what was running.
7. Refused Session entry: round executed for a Run that is over or before admission; recursion; events emitted twice.
8. Inverted range: "holds nothing" makes a refusal message odd, or a check passes with an empty range.
9. Surface list: macros, re-exports, trait impls, generics, consts, cfg, fields.
10. Abort loses its cause; BuildInfo non_exhaustive breaks literal construction outside the crate.

## Findings

No major.

### Minor

**M-1 (VERIFIED by reading). The signature list drops public trait implementations it cannot key.**
`crates/ezsdr-kernel/tests/kernel_surface.rs:1331-1337` keys an impl by the last segment of its self type, and `:1366` then drops every key that is not a Kernel name, in silence.
- `impl InputStore for BTreeMap<ContentHash, Arc<[u8]>>` and `impl InputStore for Mutex<BTreeMap<..>>` (`src/module_api.rs:1311`, `:1317`) are public and are not in `kernel_surface_signatures.txt`.
- `Display` for `Ident`, `Namespace` and `Key`, which `display_newtype!` generates (`src/spec.rs:130-137`), is not there either; `ModuleId`'s and `EventKind`'s are.
- A self type that is not a path (`&T`, `[T]`, `dyn T`) is skipped too (`:1333`); `src/` has none in the public surface today.
Scenario: after the freeze someone removes `Display for Key` or the `BTreeMap` store. `key.to_string()` or a store passed as a map stops compiling for users and the gate stays green. OV-12c says "every other line of the public Rust surface is held the same way".
Smallest fix: keep an impl when its self type OR its trait is a Kernel name, and refuse a silent drop; write the three `Display` impls out, or list the macro's invocations.

**M-2 (VERIFIED by reading). No list holds the public paths (`pub use`).**
Both lists key an item by the file that defines it (`time::domain::RATIO_TERM_CAP`); `walk_items` checks a `pub use` and then `continue`s (`kernel_surface.rs:341-372`). Users can only write `ezsdr_kernel::time::RATIO_TERM_CAP`, because `time::domain` is private.
Scenario: dropping `RATIO_TERM_CAP` from `src/time/mod.rs:23`, or `GeneratedLimits` from `src/coordinator/mod.rs:468`, or making a `pub mod` private, leaves every list line in place. Only a user inside the workspace, or the `unnameable_types` warning (types in a signature only), could tell.
Smallest fix: emit a line for each leaf of a shipped `pub use` and for each `pub mod`.

**M-3 (VERIFIED by reading). A refused `run_child` entry still does not settle.**
`crates/ezsdr-kernel/src/coordinator/pipeline.rs:1221-1225`: the admitted arm calls `run.settle()` (`:1218`), the refused arm returns without it. The disposition row says "A refused Session entry ... as the rule says"; only `submit` was repaired.
Scenario: the disconnect signal fires, then `run_child` with a bad profile returns `Rejected`; the Run stays `Running` until the next call. KC-29's paragraph (`design/06:391`) wants no end left pending across calls. The server's own disconnect path cleans up later, so nothing is lost.
Smallest fix: `run.settle();` before `Ok((entry, None))`, or say in KC-37a that it does not.

**M-4 (acceptance VERIFIED from serde's derive behaviour that the tree itself notes at `src/time/domain.rs:152`; not run). Only four of the committed document types refuse a list for an object.**
OV-10 calls every committed schema the contract, but `SessionAction`, `Action`, `Event`, `LogEntry` and `TimePoint`, read on their own, still take a list as members in order. A client can reach it: `crates/ezsdr-server/src/transport.rs:127` reads a `submit` with plain `from_value`, so `"at": [[...], 123]` or a target written as a list is admitted. The disposition row says "the four document readers" and does not name the rest as left.
Freeze risk: refusing it later takes away something accepted, and no OV-12 rule says whether that is a patch or a major.
Smallest fix: one sentence in OV-10: a document its schema refuses is outside the promise, and any release may refuse it. No code needed.

**M-5 (VERIFIED by reading). A float from 2^63 up to 2^64 is refused when its writer prints it without an exponent.**
`src/spec.rs:225`. JavaScript's `JSON.stringify(1e19)`, and this Kernel's own `canonical_json`, print `10000000000000000000`, which is now refused; at 2^64 and above the same spelling is accepted as a float. The refusal is loud and the safe direction (OV-12a can lift it), but the SB-4 text speaks only of integers.
Smallest fix: add to SB-4 "a float in that range is written with an exponent or a point".

**M-6 (VERIFIED by reading). No test names the Manifest's single clock snapshot.**
`src/coordinator/ending.rs:162`: going back to two reads (`domains()`, `sample_clock_records()`) passes every test and mutation row; FZR-10 covers only the registration half of that row. The code is right. Fix: a comment at the call is enough.

## Repairs followed and found right

- **Type check.** Compared every hand-written `Deserialize` under the four types (Rational, ClockRelation, RelativeBudget, ClockEstimate, the SampleClockRecord wire form, Ident/Namespace/Key, Finite, Scalar, Value, ContentHash, EventKind, NodeId, ResourceId, ModuleId, DataContractId) and the `default`, `untagged`, `transparent` and `tag` attributes with the committed schemas. No alias, flatten or string shorthand exists. Schema keywords in use are all handled, except `prefixItems` (one place, `plan.deps`, pairs of strings, which serde itself checks) and the range keywords (left to serde). No valid document found that is now refused.
- **Value/Scalar reader.** Same results as the untagged one for bool, i64, float, string, list, map, `-0`; null is still refused; works through a buffered (tagged) document.
- **Tie digit.** Single digits, subnormals, powers of two and trailing zeros follow through; only ties change a hash.
- **`submit`.** `ensure_live` runs first, so no round runs after cleanup; the admission guard is dropped before the round on every path; an admitted entry's order is unchanged. EA-11's reply to a refused entry stays a result.
- **Checks.** Section and stages are read once, and no `section()`/`stages()` call is left in the Kernel outside registration. The panic is contained inside `run`, so the admission lock is released normally and the violation passes through `admit_asked`.
- **Clocks.** `insert` and `rate_in` take the held guard, no lock is taken twice; a failed registration leaves what it left before.
- **Decoder, inverted range (SB-6 already says "Bounds in the wrong order hold nothing"), `Abort`, `BuildInfo`, `then_ended.late_by`** (a public field) and `lengthen_feeds` (its profile was always read by `from_json` first): right.

## Rows marked "left"

- Decoder under the locks: justified. The type is a plain `fn` over bytes, so moving the call changes no signature.
- Drift rounding: justified. The always-added tick covers the error until the product passes about 2^52 ticks; the repair changes a computed bound, not a type.
- Schema tools and `*.v1.json`: justified, internal tooling.

## Verdict: PASS

## Not checked

- Nothing was built or run: neither the tests, the mutation rows, nor that `kernel_surface_signatures.txt` equals what the test generates (looked up single lines only).
- The 4 000 000-number comparison with V8, and the `cargo-semver-checks` result.
- A port of the type check over the tree's `.json` files found no stored document of the four types, so no real Spec, profile or Manifest was put through it; the comparison is by reading.
- Python apart from `_client.py`'s diff; the hardware tests; `freeze-prep-gate.json`.
