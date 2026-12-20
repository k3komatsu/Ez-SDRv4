# Fix re-check: step-end code-review fixes of step K (plan 37)

Model: Claude Opus 5.5. Read-only. No edits, builds or git writes in any tree. I ran `rules.py --base f90f7f81` (0 problems) and read `mut-cr.log` (41/41 rows killed, including K2-21, K3-1 and K3-2, so the fixed tree compiles).

## (1) Major 1: the outer record reads only an object: resolved
- `object_only` (`domain.rs:225-242`) sits on both newtype variants. Inside `untagged`, the buffered `Content` goes to `ContentRefDeserializer::deserialize_map`, so a `Seq` is an invalid type and a `Map` is handed to the derive through `MapAccessDeserializer`. The derived `visit_map` keeps `deny_unknown_fields` and `duplicate_field`. VERIFIED by reading the code paths.
- Serialize is untouched, so X3xx and Mock bytes are unchanged. schemars_derive 1.2.2 ignores `deserialize_with` (only `serialize_with` is read, at `schema_exprs.rs:803`), so the schemas are unchanged. No other format decodes the record: there is no bincode, cbor or postcard, and every caller uses serde_json (Manifest `from_value`, reply frames, tests). An object still decodes exactly as before.
- K3-1 and K3-2 each remove exactly one restriction. Under K3-1, the stream 7-element array is accepted (`estimate` is `default`). Under K3-2, Stream refuses the port array and Port's derive accepts it. The field order in the test matches both wires. Both rows are killed.

## (2) Major 2: the drift bound is coherent but the fix is incomplete
- TM-13d (`design/01-time-model.md:174`) and K-4 (`37-untimed-devices.md:224`) are identical, and the §7.2 row agrees with them. A reader can compute `d` = (s_later − s_start)·`root_ticks_per_tick`. For a transmit clock, the burst's first sample comes from the action log, not from the record itself. A Provider can implement the bound.
- 52_631_579 ≥ 10^9·(1/0.95 − 1) = 52_631_578.95, so it holds. The test (`untimed.rs:47-58`) checks d·|ppm| ≤ ⌈d·ppb/10^9⌉·(10^6+ppm). This is exactly |d − d·10^6/(10^6+ppm)| ≤ drift term for both signs, and it matches `samples_by`'s model. It omits `uncertainty_ticks`, which makes it the stricter check.
- Q-C: this makes the owner's rule more precise without changing its meaning. "Written means guaranteed, absent means unknown" stands. The rule now names the reader-computable side, and the first H writes no drift. One consequence for Providers: a ±e tolerance becomes ⌈e/(1−e)·10^9⌉ ppb, not e·10^9. §7.2 already says so for 5 %.

### Major 1: stale copies keep the ambiguous wording that Astra Major 2 flagged
`crates/ezsdr-kernel/src/time/domain.rs:143` (doc comment), and therefore `schemas/sample_clock_record.v1.json:29`, `schemas/manifest.v1.json:447` and `schemas/server/reply_frame.v1.json:447`, together with `design/01-time-model.md:89` (§4 shape) and `plan/maintenance/37-untimed-devices.md:220`, still say "per 10^9 of (the) root time since the start's sample". That reads as elapsed true time, which is the interpretation TM-13d just ruled out. These schema descriptions are what a reader of the Manifest sees, and they freeze at v4.0.
Fix (text only): make the doc comment "How far that distance may grow for a later sample: ⌈d·ppb/10^9⌉ root ticks, `d` being the later sample's distance on the clock from the start's sample (TM-13d)." Regenerate the three schemas (description only, no version bump), and make the same edit at 01:89 and 37:220. A Neon-alone re-check is enough.

### Minor 1: a drift bound written without `uncertainty_ticks` has no stated meaning
At `design/01-time-model.md:174` (and `37:224`), the guarantee is stated only as the sum `uncertainty_ticks + ⌈d·ppb/10^9⌉`. Both fields are optional, so `{"drift_uncertainty_ppb":X}` alone is a valid record that the sentence does not cover. Fix: state the growth, "the later sample's distance exceeds the start's sample's by at most ⌈d·ppb/10^9⌉ (so it lies within `uncertainty_ticks + ⌈d·ppb/10^9⌉` when both are present)". The test already checks the growth form.

## (3) Minors: all resolved
- Astra m1: the T10 row now says the decoder alone refuses 2^64. Astra m3: `links.len() != 1` is refused at prepare, and `drive` also waits for `rec:block:`. Astra m4: the TX twins use `{}`, and `burst_case` asserts the record matches what it registered. Neon m1: (i) waits for `registered` (the first clock logs `started`, so this means a restart) and asserts A4 `discarded > 0`. Neon m2: the null-then-duplicate and drift-duplicate cases are added. Neon m3: the citations moved and the files are named (`sink_capture.rs` is correct).
- K2-21 now mutates `held` to `(n - k.min(0)).max(0)` and is killed by `held(18,19)==0` and `held(21,19)==2`. A residual gap remains, as a note only: the original fault, `held(n, span.next)` at the call site (`support/untimed.rs:214`), is again covered only by T13's timing-dependent run.
- The waits added to T13 cannot hang. `wait_until` is bounded by WAIT = 10 s. In (p) and (r), blocks are published before the first restart (held > cap only after the step-3 publishes) and are already in the link while the worker is paused, so `rec:block:` arrives.

## (4) Regressions
None found. The fix diff does not touch the coordinator, the schemas, production paths other than the `domain.rs` decoder, Python, or KNOWN_LIMITATIONS.

Blocking 0 / Major 1 / Minor 1.

**FAIL**. The fix is text only: the stale drift wording in the doc comment, the three schema descriptions, §4 and plan 37 §7.1.
