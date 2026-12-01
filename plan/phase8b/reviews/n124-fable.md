# #124 design review (AGENTS §9 step 0) — Fable 5.2 (`claude-fable-5-2`), 2026-11-21

Reviewed: `design-draft.md` (Opus), `decision.md` (owner points 1–4), `main` `2ffe3edb`, worktree `Ez-SDRv4-n124`.
Method: code reading plus a Python numeric check of the relation. The workspace was not built or run, so VERIFIED below means "read at the cited line" unless it says otherwise; nothing was executed against the Kernel or a Provider.

## Verdict: sound with changes

The direction (a2 + owner points 1–4) holds. I found no sequence where the tolerant re-match or KC-24 lets through a change larger than the band on today's keys, and no simpler alternative that covers Spec JSON, frequency and gain. Two things must change before the brief (M1, M2), and the draft's text and tests still describe the relative-only relation that owner point 4 replaced (m1).

## Major

**M1. The tolerance is not scoped to coercible keys at either Kernel site.** (owner point 1 says "coercible Num keys")
- VERIFIED: the re-match loop runs over every key of `req.requires` with no `KeyDecl` lookup (`plan/prepare.rs:242-305`, the comparison at `:293`); `coerce_provider` has no `coercible` gate either (`coordinator/admission.rs:146-150,171-236`). The draft's §2 table makes both sites tolerant and names no gate; its test "a 1-ulp `Eq` on a non-coercible key is refused at `validate`" pins validate only.
- Sequence: a non-coercible or `ext.` `Num` key declared as a `Range` (an Extension's, or the Kernel test vocabulary's); Spec `Eq(1.0)`; validate matches directly; the Module's `effective` is `1.0000000000001`. Narrowing passes (inside the `Range`), the tolerant re-match passes.
- Wrong outcome: an undeclared change on a key SB-7 says no Provider may reinterpret is accepted and written to the Manifest. Today it is refused.
- In-tree reach today: none. The only non-coercible `Num` keys are the two step keys, declared `One` (`ezsdr-radio/src/lib.rs:185-186`, RM-29), which narrowing pins exactly. It matters because the semantics freeze.
- Fix: both sites use the tolerant order only when `registry.key_decl(key)` is coercible, exact otherwise (`ext.` keys have no declaration, so exact). One Kernel test with a lying double on a non-coercible `Range` key, one mutation row on the gate.

**M2. The RF safety envelope at `validate` judges the written value, so a Spec is refused where the same value as a runtime update is admitted.**
- VERIFIED: validate-stage checks receive the Spec's `Eq` values (`plan/validation.rs:19-41`); `RfEnvelopeCheck` compares them exactly (`ezsdr-radio/src/lib.rs:307-311`, band at `:445`, gain at `:456`). At runtime the check sees the value after step 10 (`admission.rs:153-160`), at `prepare` the `effective`.
- Sequence A: envelope `max_gain_db: 3`; Spec or `connect` puts TX channel 0 in a stream (the check skips a channel in none, `:433-439`) and asks gain `3*0.1*10` (= 3.0000000000000004). Refused at `validate` by RM-19, although exactly 3.0 would be applied. The same value sent as a `SetParameter` is admitted with no coercion.
- Sequence B: band `hi_hz: 3e8`; TX frequency `0.1*3*1e9`. Same split.
- Wrong outcome: the contract's "on every path" is false at an envelope edge, and the draft's probe did not see it (it used receive only). The direction is fail-safe: `prepare` and runtime judge the grid value exactly, so nothing over a limit is transmitted.
- Options (owner, user-visible refusal):
  - (a) keep it and say so in RM-19 (a limit is judged on the written value at `validate`);
  - (b) the band and gain comparisons use the Kernel relation **at the `Validate` stage only**. One function serves all three stages (`:312`), so the stage must be passed in: tolerant at `prepare` or runtime would be unsafe, because on `ideal`'s continuous grids the applied value is `v` itself and a value over the limit would pass every stage. With the gate, the exact check on the applied value still runs at `prepare`. About 6 lines, in `crates/ezsdr-radio/src/lib.rs`, which the bench freeze covers until the 2026-11-27 records are placed (`brief.md`); the draft's "no frozen path is touched" would no longer hold, so this part lands after them;
  - (c) validate-stage checks receive `coerce`'s applied values (needs alternative A′ below).
- Recommend (b), after the bench records; (a) is the honest interim if the rest lands earlier. It is a tolerance inside a safety check, which is why the owner decides it.

## Minor

- **m1. The draft and the worktree still implement the relative-only relation.** Draft §1 ("no band at 0"), §4 ("at 0 only 0 is equal; a floor needs a unit SB-8 forbids"), test 1 ("0 matches only 0"), the worktree test (`snap(1e-300) == None`) and `SNAP_RELATIVE * point.abs()` all contradict owner point 4. SB-6a must spell the relation as `a == b` or `|a−b| ≤ max(1e-12·max(|a|,|b|), 1e-12)`: "rel AND abs" read as a conjunction would be a different rule.
- **m2. Negative zero.** With the floor, the worktree's `(value / step).round() * step` turns gain `-2.8e-17` into `-0.0` (VERIFIED: that expression compiled alone with `rustc` gives `-0.0`, sign bit set, and it passes `>= 0.0`). `Finite` does not normalise it (`spec.rs:146-158`); only the canonical form does (`hash.rs:206`). The Manifest's `effective` and the device call would carry `-0.0`. Normalise in `snap` (`point + 0.0`) and assert the sign bit in the test.
- **m3. Bounds are only half tolerant in the draft's change list.** `Range` keeps the exact `.filter(|value| *value <= max)` (`device.rs:185`), so `Eq(v)` is accepted and `Range{v,v}` refused when the grid value is 1 ulp above `v` — the `Eq`/`Range` split the draft itself cites against (a1). A continuous grid (`step: 0.0`, `ideal`'s frequency from 0, `channels.rs:719`) does not snap a value a hair outside its ends, while a stepped grid does. Both follow from owner point 2; the brief should name them.
- **m4. Two judges of "is this a coercion".** At Spec time the Kernel honours whatever the Provider lists (preview, then policy: `matching.rs:167-195`, `prepare.rs:153-198`); at runtime it decides itself and ignores the list (`admission.rs:223-227`). A Provider that reports a within-tolerance coercion is refused under `reject` in a Spec and admitted silently as an update (the draft's "Residual"). Make the Kernel the one judge: a reported coercion whose `applied` equals `requested` under SB-6a is refused as a malformed report at both sites, in SB-44's style, for `Num`–`Num` pairs only (an `Int` answered by a `Num` stays a real coercion, `admission.rs:220-223`). Then no Provider can disagree with the Kernel about the band's edge on `Eq`. Not checked: whether an existing reporter (a test double, a Sink) lists a coercion whose `applied` equals its `requested`; search before choosing refusal over dropping.
- **m5. Node selection stays exact.** `pick_node` prefers a node that satisfies every constraint directly (`matching.rs:25-36`); `Eq(v)` 1 ulp off satisfies none and takes the first free node of the kind, where `Eq(g)` takes the node that declares `g`. Harmless today (every stream node of a kind declares one grid, RM-29); INFERRED to bite when one tree holds same-kind nodes with different grids (an 8b compound instance with two master clocks): the rate is then coerced on the wrong node or refused. Record it as a limit of owner point 1 and revisit in 8b.
- **m6. One ball, one grid value: true of today's grids only.** Rates are ≥ 9.8e-4 apart relative (Python check), frequency 1 Hz, gain 0.5 dB. Nothing enforces it for a future grid. Add the producer obligation to RM-8 (adjacent grid values are never SB-6a-equal) and one pure test over every profile's grids.
- **m7. What the Kernel no longer catches.** On a `Range`-declared key (frequency, gain, `ideal` rate) a Module whose `effective` differs from its own `coerce` answer by up to the band now passes; the exact re-match refused it. The draft's answer (bit-exact `effective` tests per Provider) is acceptable; A′ would close it in the Kernel.
- **m8. `Int` requests.** The draft's record rule (`requested.cmp_applied(&num(applied))` on `Scalar`s) keeps the Provider and the Kernel agreed that an `Int` request is exact; the worktree's `grid.snap(number(requested))` does not (it compares after `as f64`). No current grid has an integer within the band of a non-integer grid value (nearest is 5e-9, N = 3), so this is a pin, not a bug: one test with `Eq(Int)`.
- **m9. Text that becomes false.** SB-6 and `spec.rs:313-319,348-359` say every comparison decides by one relation; the `Eq` schema description says "Exactly this value." SB-6a should say it is not an equality (not transitive: `g(1+0.9e-12)` and `g(1−0.9e-12)` each equal `g` and not each other, checked) and is used only where an applied value meets a request. Descriptions may be corrected in place (OV-12).

## Prompt questions, briefly

1. **Accepts what it should refuse / refuses what should pass.** Accepts: M1 only. A change larger than the band is still refused on every key; a value off the grid inside the band is m7. A grid step below the floor: m6. Refuses: M2, m3, m5.
2. **The absolute floor of 1e-12 in a unit-free Kernel.** Safe for the three coercible keys and for every key `plan/maintenance/33-radio-generality.md` foresees (G12, G13, G18: hertz, decibels, switches; INFERRED from that list). It is unit-dependent in principle: below magnitude 1 the relation is purely absolute (`1e-9` and `1.0005e-9` compare equal, checked), so a future coercible key in seconds or as a ratio would lose values. The relative part is physically safe in any unit; only the floor is not. The floor has to be in the Kernel function, or the re-match refuses gain `-2.8e-17 → 0`. Recommendation: keep the Kernel constant and freeze it with a Vocabulary obligation in SB-6a (a coercible `Num` key's unit keeps its grid step and smallest meaningful value far above 1e-12; otherwise the key is an `Int` in a finer unit), plus m6's test. A `KeyDecl` field is a Kernel schema change for a value no present or planned key wants to differ; rejected.
3. **Freeze, hashing, Manifest, schema, Mock.** Hashes and canonical forms are untouched (exact). The Spec keeps `v`, `effective` holds `g`, the action log keeps `v` (`session.rs:120-121`, VERIFIED): consistent with point 3. No schema shape changes. The applied set does not widen beyond ±1e-12 at range ends, and the X310 clips there. What freezes: the constant, the floor and the scope (M1) — settle all three now.
4. **Provider and Kernel at the band's edge.** They agree on `Eq` when both call one function on the same two `Scalar`s (m8) and the Kernel refuses a contrary report (m4). They can still disagree on bounds until m3 is fixed.
5. **Simpler alternatives.**
   - *The client snaps, or sends exact rationals.* The client does not know the grid before `connect`; frequency and gain grids are not declared as value lists; hand-written Spec JSON and other clients stay broken; rationals are a new `Scalar` kind. Rejected.
   - *The Kernel exempts an `effective` on the declared grid.* A silent 18 → 20 MS/s is on the grid, so MA-12 loses its catch; `Range`-declared keys have no grid in the Kernel. Rejected.
   - *A′: judge at `validate`, pin at `prepare`.* The Kernel compares `coerce`'s applied value with the request once, at `validate`, with the same relation, keeps it, and at `prepare` requires `effective` to be exactly that value. The predicate does not go away (the draft is right), but it runs at one Spec-time site, m7 closes, and validate-stage checks could be given the applied value (M2 option c). Cost: a new `AdmissionResult` field (schema, Manifest), `plan()`'s re-run, roughly twice the Kernel diff. Better in principle; worth it only if the owner picks M2 (c). Otherwise (a2) with M1, M2 (b) and m4 is the lean choice.

## Owner points

1. **M2**: a value within the tolerance of an RF-envelope limit at `validate` — (a) refused and documented, (b) tolerant edge at the `Validate` stage only, landing after the bench records (recommended), (c) checks judge the applied value (A′).
2. **Point 4, confirmed with a condition**: the floor is frozen with the Kernel, so a later coercible key whose values are small in its unit must be an `Int` or use a larger unit. Accept that obligation in SB-6a, or drop the floor (gain `-2.8e-17` is then a recorded coercion).

Decided by the orchestrator, not the owner: M1, m1–m9, and whether A′ replaces (a2).

## Not done

- The workspace was not built; M1 and M2 were not executed (code reading only). The draft's probe results were taken as given.
- The UHD Module on the FakeDevice was not probed (the draft's INFERRED stands).
- The validate-stage checks of `ezsdr-sim` (`channel.rs:90`, `lib.rs:60`) were not read; M2 was checked for the RF envelope only.
- Cost: not readable from inside this run; the orchestrator has the usage figures.
