# #124 — a requested value within a relative 1e-12 of a grid value: design draft (AGENTS §9 step 0)

Opus, 2026-11-21, written from `design-brief.md`. Base: `main` `2ffe3edb`, plus the worktree `Ez-SDRv4-n124` (a Provider snap and 3 coerce-level tests). Code claims cite `path:line` on `main` unless marked *worktree*. UHD is cited at tag `v4.10.0.0`. The probe (§5) ran in a copy outside the tree.

## 0. Verdict and recommendation

**The direction is sound, with one refinement.** The owner asked for one Kernel function used by "matching and the re-match". I recommend **(a2)**: use that function only where a value the Provider *applied* meets the *request*. That means three places:

- MA-12's re-match at `prepare`;
- KC-24 step 10, the runtime coercion decision. The direction does not name this site, but it needs the function;
- RM-8's coercion decision, which `Grid::snap` makes.

Validate's capability matching (`binding::satisfies`) stays exact.

**VERIFIED by the probe (MockRadio `x3xx`, §5):** the re-match and KC-24 are enough.
- **Without them** (the Provider snap alone):
  - `1/(11/200e6)` fails at `Prepare` under both `accept` and `reject`, from the MA-12 re-match;
  - frequency `0.1*3*1e9` fails the same way under its default `reject`;
  - a Session frequency update gets a Kernel-made coercion ("RS-17: coerced by its Provider") and a warning.
- **With them**: all four Runs complete with no coercion, and `effective` is `200e6/11` or `3e8` to the bit. A request 1e-9 off is still a coercion.

The tolerance is part of what *coercion* means, not part of what *matching* means: an applied value within 1e-12 of the request is the request.

## 1. The user-facing contract

**An experimenter can:**
- **Write a nearby value.** Give `Eq(v)` on a coercible numeric key, with `v` within a relative 1e-12 of a grid value `g`. That means `|v−g| ≤ 1e-12·max(|v|,|g|)`, which is Python's `math.isclose(v, g, rel_tol=1e-12)`; checked identical on 200 000 random pairs. Then:
  - exactly `g` is applied;
  - no `Coercion` is recorded and nothing is warned;
  - `reject` does not refuse it.
- **Expect it on every path:**
  - a Spec;
  - a Session's `connect` (RS-12);
  - runtime and schedule updates of frequency and gain (KC-24).
- **Count on these values being near enough:**
  - a value computed in double precision. As examples, `1/(N/200e6)` misses 182 of the 639 grid rates by 1 ulp, `200e6*(1/N)` misses 123, and `0.1*3*1e9` gives 300000000.00000006;
  - a value written with 13 or more significant digits. The largest relative error over the whole grid is 4.7e-13.
- **Keys this applies to:** the coercible `Num` keys, `radio.{rx,tx}.s<k>.sample_rate_hz` and `radio.{rx,tx}.c<n>.{frequency_hz,gain_db}` (`crates/ezsdr-radio/src/lib.rs:181-182,189`). These are the only `Num` keys any Vocabulary declares: `grep -rln "KeyDecl {" crates/*/src` finds only the radio, the Kernel's test vocabulary and `ezsdr-sink`, whose key is `Int`.
- **What a Spec Run records:**
  - `spec` keeps `v`;
  - `prepare.effective` and `run.effective()` hold `g`;
  - there is no entry in `coercions_preview` or `coercions`.
- **What a runtime update records:** the action log keeps `v` with no coercion, and KC-27's configuration holds `g`. The Kernel writes `g` nowhere else (`Outcome::Admitted`, `session.rs:90-103`). See owner point 3.

**An experimenter cannot:**
- **Be further off.** Beyond 1e-12 the value is still a coercion. A 12-digit `18181818.1818` is 1.00007e-12 from `200e6/11`, so it is coerced.
- **Rely on a band at 0.** Gain `0.3−0.1−0.2 = −2.8e-17` is still refused as outside 0…31.5.
- **Expect exact keys to snap.** These still refuse a request 1 ulp off at `validate`, as today:
  - non-coercible keys (`frequency_step_hz`, `gain_step_db`, `ext.` keys);
  - every `Int` key;
  - an `Int` request.
- **Assume bounds and `Set` behave the same.** That is owner point 2.
- **Get a value off the grid.** None is ever applied.

## 2. Every comparison site

| Site | Compares | After | Why |
|---|---|---|---|
| `binding::satisfies` (`binding.rs:171-232`): validate (`matching.rs:27,48,81`) and RM-30 capability keys (`channels.rs:808-817`) | request vs. declared capability | **exact** | SB-6's single relation (findings D24, D50, `spec.rs:313-319`); `sb_6_equality_is_exact_and_the_matcher_agrees` (`tests/spec_binding.rs:4011-4048`) is untouched; a coercible key that misses reaches `coerce` (`matching.rs:95-104`), and its snapped `applied` is accepted (`:140-145`) |
| MA-12 narrowing (`prepare.rs:12-30`) | `effective` vs. the Provider's own declaration | **exact** | Module vs. Module. It pins "a grid value exactly" only for `One` and `AnyOf` declarations (the `x3xx` rates). Frequency, gain and `ideal` rates are declared `Range` (RM-29; `channels.rs:801-806`), so an unsnapped `effective` there would pass narrowing *and* the tolerant re-match. That case is RM-8's producer obligation, pinned by tests (§8) |
| SB-44a (`prepare.rs:165-168`), SB-44 (`:267`), SB-44 false request (`plan/coercion.rs:33`) | report vs. preview; echoed `requested` | exact | Module vs. Module (MA-11), or an echo |
| **MA-12 re-match** (`prepare.rs:293`) | Spec constraint vs. `effective` | **tolerant** | #124's refusal (probe) |
| **KC-24 step 10** (`coordinator/admission.rs:223-227`) | Action value vs. `applied` | **tolerant**, kinds equal; `*value = applied` moves out of the `if` | probe: otherwise a Kernel-made coercion; KC-27 must hold `g` |
| **RM-8** (`crates/ezsdr-radio/src/device.rs:159-200`) | request vs. grid | **tolerant**: the `Eq` path and the coercion record use `Grid::snap` (*worktree*), which calls the Kernel function | one tolerance band, so the Provider and the Kernel cannot disagree at its edge |
| `Grid::{contains, nearest, at_or_above, at_or_below}` | — | unchanged | called by bench-frozen code (`crates/ezsdr-radio/src/measurement.rs:151-152,468`; `crates/ezsdr-radio-uhd/tests/common/measurement.rs:995`) |
| `x3xx::decimation` (`x3xx.rs:86-96`); UR-12's read-back | applied rate vs. `mcr/N` | exact | bit-exact on hardware (§6) |
| `Scalar`'s `PartialEq`/`PartialOrd` (`spec.rs:320-346`), hashes, SC-2 | — | exact | a tolerance is not transitive, so it cannot be an equivalence |
| `TestProvider` (`crates/ezsdr-kernel/tests/support/doubles.rs:689-692`) | test double | use the Kernel function | its absolute `f64::EPSILON` is a third, ad-hoc tolerance |

## 3. Alternatives

- **(a2) — recommended.** One function, `Scalar::cmp_applied(&self, applied) -> Option<Ordering>`, with the constant beside it in `spec.rs`. It behaves like `partial_cmp`, except that two `Num`s within the tolerance compare `Equal`. Its callers:
  - the re-match, through a variant of the `satisfies` table parametrised by its order;
  - KC-24 step 10;
  - `Grid::snap`.

  The relation is stated once, as a new SB-6a. This answers `mech:radio-rule-implemented-twice` and `mech:fact-stated-twice-in-spec`.
- **(a1): the tolerance inside `satisfies`** (its `cmp`, `binding.rs:173`). Rejected:
  - it loosens narrowing (`prepare.rs:13`) unless the table is split anyway;
  - validate gains nothing (probe);
  - tolerating only `same` (`:183`) would make `Eq(v)` and `Range{v,v}` disagree, which is the split D24/D50 removed;
  - by my reading of SB-7's intent (`matching.rs:92-94`: an Extension has "nothing that says a Provider may reinterpret its value"), the Kernel should not reinterpret a non-coercible key. SB-7's text is not violated, because the key would match directly.

  If the owner prefers (a1): narrowing gets its own exact table, and `pick_node`, `need_satisfied` (`matching.rs:27,48`) and `channels.rs:809` inherit the tolerance.
- **(b): a tolerance declared per capability (Provider) or per KeyDecl (Vocabulary).** Rejected:
  - it changes the schema of a Kernel type for one value no key wants to differ;
  - per Provider, MockRadio and the UHD Module could match one Spec differently;
  - (a2) already scopes through the existing `coercible` flag.
- **(c): carry validate's `applied` to `prepare` and compare exactly.** Rejected: validate does not judge `applied` against the request (`matching.rs:140-145`). So (c) either drops MA-12's catch of an undeclared change (a silent 18 → 20 MS/s would pass), or needs the same predicate plus a new `AdmissionResult` field.
- **(d): keep exact.** Rejected by the owner.
- **(e): name grid points exactly** (an `Int` decimation key, or a client rounding helper). Rejected:
  - it changes the user contract for rates;
  - it is device-specific;
  - it does not cover Spec JSON or frequencies.

## 4. Principles that decide cases

- **Points and bounds.** The re-match uses `cmp_applied` as an order, so a bound within the tolerance counts as reached. The Kernel then accepts either rule RM-8 picks for bounds and `Set` (owner point 2).
- **Integers.** Only `Num`–`Num` is tolerant. `Int`–`Int` and `Int`–`Num` stay exact (`cmp_int_num`, `spec.rs:360`). The pin: `Int(10^15)` vs. `Num(1e15+0.25)` (2.5e-16 apart) stays unequal.
- **Zero, NaN and infinity.**
  - At 0 only 0 is equal. An absolute floor would need a unit, which SB-8 forbids the matcher to know.
  - `Num` is `Finite` (`spec.rs:150`), so NaN and infinity never reach the function.
  - `Grid::snap` keeps its finiteness check.
- **Grids.** No tolerance ball holds two grid values:
  - frequency: ±6 mHz at 6 GHz on a 1 Hz grid (`x3xx.rs:176`);
  - gain: ±3e-11 dB on 0.5 dB;
  - rate: neighbouring rates are at least 3.9e-3 apart (relative).
- **Other Modules.** The Kernel never compares a Sink's or an Executor's key against a request. A Vocabulary `Num` key is covered only if it is coercible. A quantity that needs more than 12 significant digits should be an `Int` in a finer unit, as time already is (§15).
- **Determinism and hashes.**
  - The function is pure IEEE arithmetic, so every platform gives the same verdict.
  - The Spec hash is the hash of the document (OV-15a).
  - A Spec Run's Manifest keeps both values.
- **Not an equivalence.** `cmp_applied` is never used for keys, deduplication or hashing.

## 5. The probe (VERIFIED, MockRadio)

**Setup.**
- Copy of the n124 worktree under the session scratchpad (`probe/tree`).
- An env switch (`N124_TOLERANT`) adds an `Eq` `Num`–`Num` tolerance at `prepare.rs:293` and `admission.rs:223` (validate untouched).
- A test in `crates/ezsdr-acceptance/tests/v58.rs` uses the `x3xx` Mock profile and `experiments::receive`.
- Build: `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`.
- Logs: `probe/run-exact.log` and `probe/run-tolerant.log`.

| Case | Snap only | Snap + (a2) |
|---|---|---|
| `1/(11/200e6)`, `accept` | `Failed{Prepare}`, MA-12 re-match | completes; no preview; `effective` 18181818.181818184 |
| same, default `reject` | `Failed{Prepare}` | completes, same |
| `200e6/11·(1+1e-9)`, `accept` | a coercion | a coercion (unchanged) |
| frequency `0.1*3*1e9`, default `reject` | `Failed{Prepare}`, MA-12 re-match | completes; `effective` 3e8 |
| Session `SetParameter` frequency `0.1*3*1e9` | a coercion "RS-17: coerced by its Provider" plus a warning | admitted; no coercion; `effective()` 3e8 |

The UHD Module on the FakeDevice was not probed (INFERRED to behave the same):
- its `coerce` is the description's (UR-11);
- its `effective` is that configuration (`crates/ezsdr-radio-uhd/src/provider/mod.rs:657`);
- the FakeDevice clips as UHD does (`design/18-uhd-radio.md:417`).

## 6. Hardware evidence

**VERIFIED from UHD source:**
- `set_output_rate` calls `coerce_decim(get_input_rate(chan)/rate)` (`host/lib/rfnoc/ddc_block_control.cpp:169-181`).
- `coerce_decim` "Return[s] the closest possible decimation value to the one requested" through `_valid_decims.clip(requested_decim, true)` (`:642-648`). Ties go to the smaller decimation: `x3xx.rs:98-101` and `plan/phase8/54-mock-vs-x310-facts.md:19`.
- The output rate is `samp_rate_in / decim` (`:282`).
- `set_rx_rate` warns "Could not set RX rate" on an *exact* mismatch (`multi_usrp_rfnoc.cpp:1326-1331`; TX at `:2014`).
- UHD's own rate equality is an *absolute* 0.1 Hz (`math.hpp:173,248-252`, used at `ddc_block_control.cpp:349-355`).

**INFERRED from that arithmetic:** a request 1 ulp off `200e6/N` clips to `N`. The Module never sends one: it sends `coerce`'s grid value.

**VERIFIED on the bench:** the read-back rate sets of the `raw-device-coercion` condition (639 trials each) equal Python's `200e6/N`, bit for bit.
- Records: three in `bench/2026-10-28-record-suite/results/measurements/`, two in `bench/2026-11-13-n67-records/results/measurements/`.
- Streams: rx s0 and tx s0 in all five records; rx s1 and tx s1 in the two two-stream records.
- So the device's rate is exactly `200e6/N`, and UR-12's exact read-back (`design/18-uhd-radio.md:212`) stays right.

**Not measured:** a request 1 ulp off, on hardware.

## 7. Existing promises

- **SB-6:** exact, unchanged. **New SB-6a** states the applied-value relation once.
- **SB-7:** kept.
- **SB-44 and SB-44a:** unchanged.
- **SB-46:** a difference within the tolerance is no change, neither declared nor undeclared. Its text stands.
- **MA-12:** one clause, "re-match with SB-6a's relation". Narrowing stays exact.
- **KC-24 step 10** (`design/06-kernel-coordinator.md:296`): "differs" becomes "is not the requested value under SB-6a, or is of another kind"; the applied value replaces the asked one in either case.
- **RM-8** (`design/07-radio-model.md:92`) and **MR-6 step 3** (`design/09-mock-radio.md:92`): one clause each.
- **UR-12:** unchanged.
- **EA-16 and the Python client:** no text on exactness (`grep coerc design/16-easy-api.md python/ezsdr/*.py`: none).
- **KNOWN_LIMITATIONS:** no entry for #124. KL-40 holds: a TX rate within the tolerance below 1 MS/s *is* 1 MS/s.
- **Vision §11, "must not silently change its waveform timing"** (`design/vision/02-spec-binding-and-compilation.md:225`): timing comes from the decimation integer (UR-12; `design/09-mock-radio.md:273`, M3) or from an integer `ideal` rate, never from the float's last bits.
- **"Mock enforces the hardware envelope":** the applied set is unchanged. The X310 itself clips every rate.
- **Old documents (invariant 39):**
  - no schema changes. `Constraint::Eq`'s "Exactly this value." (in nine schemas) stays true of matching;
  - before the freeze, a meaning may change without a version bump (AGENTS §6);
  - Session replay checks only the profile hash (`session.rs:161`).
- **Residual:** a Provider that ignores RM-8 would still get a 1-ulp coercion recorded at Spec time (the Kernel trusts its report, SB-44) but not at runtime. No in-tree Provider does this, so no rule is needed.

## 8. What becomes impossible later, and the change list

**Impossible later:**
- After v4.0, SB-6a's constant and scope are frozen Kernel semantics, so a per-key tolerance has to be decided now. Recommended: none.
- A coercible `Num` key cannot record a change below 1e-12; a grid that fine would need an `Int` key.
- `cmp_applied` can never become `PartialEq`.

**Kernel (about 35 lines):**
- `spec.rs`: the constant and `cmp_applied`.
- `binding.rs`: a `satisfies` table parametrised by its order.
- `prepare.rs:293`.
- `admission.rs:223-227`.
- `doubles.rs:690`.

**Radio (about 30 lines):**
- `device.rs`:
  - `Grid::snap` (*worktree*) calls `cmp_applied`, and `SNAP_RELATIVE` goes;
  - the `Eq` path snaps before the whole-hertz check;
  - the coercion record is `requested.cmp_applied(&num(applied)) != Some(Equal)`;
  - `Set` and bounds follow owner point 2, through `snap(x).or_else(|| grid.at_or_above(x))` and its mirror. The `Grid` methods stay untouched.

**Specs:** SB-6a (new, about 3 lines and a *Test:* line), MA-12, KC-24 step 10, RM-8 and MR-6. One clause each, a Changes row each, no issue numbers.

**Tests, failing first (about 300 lines):**
1. The pure function:
   - 0.9e-12 inside, 1.1e-12 outside, both signs;
   - symmetric;
   - 0 matches only 0;
   - `Int` exact;
   - cross-kind gives `None`.
2. Kernel, with a silently snapping double:
   - the re-match passes at 1e-13 under `accept` and `reject`, and refuses at 1e-9;
   - an unsnapped `effective` against `AnyOf` is refused by narrowing;
   - a 1-ulp `Eq` on a non-coercible key is refused at `validate`, which pins the scope.
3. KC-24 (Session and schedule):
   - no coercion, and `effective()` is `g` exactly;
   - 1e-9 off is coerced;
   - under `reject`, admitted or refused accordingly.
4. Full Spec Runs on MockRadio and on the UHD Module (FakeDevice). Cases:
   - the §5 cases;
   - gain `3*0.1*10`;
   - `ideal` `1e6·(1+1e-13)`.

   Each Run asserts a **bit-exact `effective`** for rate, frequency and gain: narrowing cannot catch an unsnapped `Range` value.
5. One Python test: `connect(rx=Stream(sample_rate=1/(11/200e6)))` gives `200e6/11` and no warning.
6. Bounds and `Set`, as owner point 2 decides.

**Mutation rows (about 10, each killed by an assertion):** the tolerance arm, its `Int` guard, the re-match, narrowing, `satisfies`, KC-24's comparison and its value replacement, the RM-8 record, snap's band, and `Set`/bounds.

**Risk:** not risky by §9 step 1. Sol reviews the code.

**Bench freeze:**
- No frozen path is touched.
- The `Grid` methods the frozen code calls are unchanged.
- No hardware test computes an RM-8 expectation. `grep -rn coerc crates/ezsdr-radio-uhd/tests/{hardware.rs,common/}` finds:
  - the `CoercionFidelity` assertion;
  - an empty `Outcome::Admitted` (`common/mod.rs:1230`);
  - the raw-device measurement (`common/measurement.rs:1084-1190`), which compares read-backs through untouched `Grid` methods.
- #124 is `phase:8b`, so I recommend landing it after the 2026-11-27/30 records (orchestrator's call).

## 9. Owner points (user-visible; one at a time)

1. **Scope.** The tolerance applies where a Provider's value meets the request: the re-match, runtime updates and RM-8, which means coercible keys only. Validate's matching stays exact. *Recommend yes;* the alternative is (a1).
2. **Bounds and `Set` in RM-8.** These are not coercions, so nothing is recorded either way. *Recommend tolerant:* a bound or member within 1e-12 of a grid value names it; about 6 Provider lines; the Kernel is the same either way. With exact bounds:
   - `Min(1/(3/200e6))` applies 100 MS/s (not 66.67);
   - `Max(1/(11/200e6))` applies 16.67 MS/s (not 18.18);
   - `Set([1/(11/200e6), 20e6])` applies 20 MS/s.
3. **What a runtime update records.** The action log keeps the asked `v`; the Kernel writes the applied `g` nowhere. *Recommend accepting this:* `g` is the unique grid value within the tolerance of `v`, and the alternative is a schema field.
4. **The documented limit.** There is no band at 0, and 12 significant digits can miss. *Recommend* one sentence in RM-8 and no KL entry: this is not new behaviour, it is rare, and the refusal names the value.
