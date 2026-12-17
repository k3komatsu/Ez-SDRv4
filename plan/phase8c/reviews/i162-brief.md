# #162 brief — every Replay booking's earliest start adds a declared 2 ms preparation term (RM-40)

Issue: [#162](https://github.com/k3komatsu/Ez-SDRv4/issues/162). Owner decisions 2026-12-17 ([01-replay-decisions.md](../01-replay-decisions.md), last entry; on the issue). The final decision replaces the earlier value-change conditions: **every** Replay booking adds the term, whether or not it changes transmit values. Bench: [bench/2026-12-15-8c3/README.md](../../../bench/2026-12-15-8c3/README.md) row 5. Tree `work/i162` from `main` `fc117ec3`.
Test plan: [i162-test-plan.md](i162-test-plan.md). Implementer: DeepSeek V4.1 Flash (the test plan fixes what, where and which tests). Revision 3.

## Risk

**Risky** (AGENTS §9 step 1): it moves the earliest start, and so the on-time/late decision, of every Replay booking on both Providers (a deadline), and the declared link schedule after a cancel. It also changes what the Mock models against the hardware (a fake/hardware boundary). Steps 2–3 apply.

## Why (VERIFIED from code and the bench)

A Replay booking's owner does work between the receipt and the first byte of its upload: `begin` (`crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:500-582`) configures staged values (`apply_values`, `tx.rs:543`, when the device lacks their generation) and sets up the record slot before `upload` waits for the link head (`tx.rs:639`). The order is already in the device's link queue (`control.rs:888`), so the uploads behind it wait meanwhile. `ezsdr_radio::replay::booking_floor` (`crates/ezsdr-radio/src/replay.rs:290-310`) counts none of it.

The 12-15 bench measured receipt to upload start as follows (OBX and UBX, one port each, 10 MS/s, host side):
- 1.13–1.45 ms with a ±0.5 MHz value change;
- **0.20–1.37 ms without one**, which is also uncounted today.

One constant term covers both cases and keeps the Mock and the UHD Module identical. LO settling is INFERRED to overlap the ≥ 10 ms upload and the 5 ms issue lead. Two channels were not measured (INFERRED within the term).

## The term

- Name: **`radio.perf.tx_prepare_ns`**. It is a booking's preparation before its upload, values configured included, and it applies to every booking. `tx_configure_ns` would suggest a booking that configures nothing has no such term. The name follows `radio.perf.tx_upload_fixed_ns` (`tx_` + what + `_ns`). Type `int`, not required, `reject`, no update class.
- Value: **2 000 000** ns, on both links, in `x3xx::replay_terms` (`crates/ezsdr-radio/src/x3xx.rs:466-469`). New field `ReplayTerms::tx_prepare_ns: i64`, doc: "`radio.perf.tx_prepare_ns`: how long a booking takes from its receipt to the start of its upload (its values configured included)." The Mock reads it through `profile.replay_terms()` and the UHD Module through `core.description.replay`: one value on both.
- Measurement rule: `LowerBound` (declared ≥ measured). The bench's worst, 1.45 ms, is under 2 ms.

## Where the term enters (RM-40's composition)

The preparation runs in the stream's owner before the upload and does not delay the uploads ahead of it. It moves the upload's own `ready`, and the link wait may hide it:

`ready = max(instant(at_or_after(decided)), stop_bound) + prepare`, `floor = max(ready, link_free_at) + upload + lead`, `prepare = ticks(tx_prepare_ns)`.

`booking_floor`'s signature is **unchanged** (no new argument; RP2C-20's anchor and every caller stay). `BookingFloor` gains `prepare_ticks: i64` (the term inside `ready`). New body after `let lead = …` (prototyped):

```rust
    let prepare = ticks(terms.tx_prepare_ns).map_err(FloorRefusal::Ticks)?;
    // The preparation runs before the upload and holds no link ahead of it: it delays the upload's own start only (RM-40).
    let ready = start_floor(decided, stop_bound, None, 0, prepare, &at_or_after, &instant).ok_or(FloorRefusal::DoesNotFit)?.floor;
    // `ready` is at or after the snapped receipt, so as the Stop term it makes the base `max(ready, link_free_at)`.
    let floor = start_floor(decided, Some(ready), link_free_at, lead, upload, at_or_after, instant).ok_or(FloorRefusal::DoesNotFit)?;
    Ok(BookingFloor { floor, ready, upload_ticks: upload, prepare_ticks: prepare })
```

`start_floor` is unchanged. Update the doc comments of `BookingFloor.ready` and `booking_floor`.

### A cancel inside the preparation (Neon scenario 1, kept)

On 10 GbE `chunk_hold_ns` is 689 853 ns, under the 2 ms term. A cancel inside a booking's declared preparation freed the link at `now + hold` in the declared schedule, while the real owner holds its queue place until `begin` returns. With the term on every booking, this shows only for an upload **already behind** the cancelled one whose own `ready` is earlier. That happens when the cancelled booking's `ready` was pushed later by a Stop bound of its own stream. A booking made after the cancel is ready at least `now + prepare`, which hides the hold.

**Fix, in the shared rule:** `Upload` gains `prepare: i64` (from `BookingFloor.prepare_ticks`; 0 in every existing test literal). `cancel_upload` keeps its line verbatim, so RP2B-285/286/303/304 still match, and adds two:

```rust
    let freed = end.min(now.saturating_add(hold));
    // A preparation that may have begun by `now` holds the owner's place on the link until it ends: the earlier of `ready` and `now` plus the term (RM-40).
    let prepared = uploads.iter().find(|upload| upload.order == order).map_or(now, |upload| upload.ready.min(now.saturating_add(upload.prepare)));
    let freed = freed.max(prepared);
```

- A cancel inside the declared preparation frees no earlier than `ready`.
- A cancel before it frees no earlier than `now + prepare`, never at the Stop bound that delayed `ready`. The owner may begin before the declared start: its `begin` waits for the last repeat to settle, which can come before the bound.
- `prepared ≤ ready ≤ end`, so the result never passes the upload's end.
- With `prepare = 0` it is today's rule.
- A recorded Ceiling was rejected: the Mock could then accept a booking behind the cancel that the UHD Module serves up to about 1.3 ms later (§59).

Prototype (a `/tmp` copy of `fc117ec3`; the diff is outside the tree at `~/.cache/ezsdr-fixes/i162/proto.diff`):
- The rule, the declarations, the schema regeneration, the new tests and the updated existing tests (the test plan lists them).
- `ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-radio-uhd` (lib and `tests/fake.rs`) and `ezsdr-acceptance` all pass, except three tests that need `plan/` and `python/`, which the copy does not have.
- clippy is clean after the key's doc comment.

## Sites to change

| # | File | Change |
|---|---|---|
| 1 | `crates/ezsdr-radio/src/x3xx.rs` | `ReplayTerms.tx_prepare_ns` (after `tx_issue_lead_ns`); `replay_terms` adds `, tx_prepare_ns: 2_000_000` after `tx_issue_lead_ns: 5_000_000` (RP1-12f's anchor stays); the struct doc (line 450): "the other three are lower bounds" → "the other four" (it flows into `envelope.v1.json`) |
| 2 | `crates/ezsdr-radio/src/replay.rs` | `Upload.prepare`; `BookingFloor.prepare_ticks`; `booking_floor` body as above; `cancel_upload` as above |
| 3 | `crates/ezsdr-radio/src/lib.rs` | `keys::TX_PREPARE_NS = "radio.perf.tx_prepare_ns"` after line 51, with the doc `/// The preparation of one Replay booking before its upload, in nanoseconds (RM-4, RM-40).` (clippy warns on a missing doc); `key_decl(keys::TX_PREPARE_NS, Int, false, Reject, None),` after line 186 |
| 4 | `crates/ezsdr-radio/src/channels.rs:584-591` | `(keys::TX_PREPARE_NS, terms.tx_prepare_ns),` after the `TX_UPLOAD_FIXED_NS` pair; comment "the four Replay keys" → "the five" |
| 5 | `crates/ezsdr-radio/src/measurement.rs` | `\| keys::TX_PREPARE_NS` in the `LowerBound` arm after line 306; `keys::TX_PREPARE_NS => Worst::Number(description.replay?.tx_prepare_ns as f64),` after line 379; the in-file name list at line 705 gains `"radio.perf.tx_prepare_ns"` |
| 6 | `schemas/radio/envelope.v1.json` | regenerate: `EZSDR_UPDATE_SCHEMAS=1 cargo test -p ezsdr-radio --test radio_model rm_20_schema_freeze`, then run it again without the variable. No version bump, no `SCHEMA_CHANGELOG.md` entry (AGENTS §6); unknown versions stay refused. Nothing deserializes a `RadioEnvelope` (VERIFIED) |
| 7 | `crates/ezsdr-mock-radio/src/lib.rs` | `replay_floor` (line 2105) returns `Result<(StartFloor, i64, i64, i64), String>`, the fourth element `floor.prepare_ticks`. Its users keep `\|(floor, ..)\|` and `Some((floor, ..))` (RP1-23b). Line 2405: `if let Some((_, ready, dur, prepare)) = replay_floor {`; line 2411 pushes `Upload { order: held.order, ready, dur, prepare }` |
| 8 | `crates/ezsdr-radio-uhd/src/provider/replay.rs:84` | `admit` pushes `Upload { order, ready: floor.ready, dur: floor.upload_ticks, prepare: floor.prepare_ticks }`. Nothing else in the Provider changes: `floor` already calls the shared composition |
| 9 | `crates/ezsdr-radio-uhd/src/fake_replay.rs:874` | the `ReplayTerms` literal gains `tx_prepare_ns: 0` |
| 10 | tests and docs | as the test plan says: the new tests, the existing tests whose literals shift by 2 ms (listed there with their new values), the declaration tests, and doc comments that state a floor |

Not changed: `control.rs`, `owner_tests.rs`'s `Own::floor`, `replay_run.rs`, the parity oracle `replay_floor` (all call the shared composition, so they follow). `claim_floor` (`provider/replay.rs:219`, the issue-edge check) is unchanged: the preparation is long done at the claim.

## Spec text (DA-1; `rules.py --base fc117ec3` must pass; no new line over 1 500 characters outside a Changes table)

- **RM-40** (`design/07-radio-model.md`):
  - One new bullet after the `start_floor` bullet: "- The preparation term: a booking's upload is ready `tx_prepare_ns` after its receipt and the Stop bound (`radio.perf.tx_prepare_ns`, 2 ms on both links, a lower bound: the owner configures the booking's values and readies its upload first), `ready = max(instant(at_or_after(decided)), stop_bound) + prepare`, and the floor is `max(ready, link_free_at) + upload + lead`. The preparation delays no upload ahead of it. `booking_floor` composes it and returns it as `prepare_ticks`."
  - The uploads bullet (line 416): "its own earliest (the snapped receipt and the Stop bound)" → "its own earliest (the snapped receipt and the Stop bound, plus the preparation term)". After "…the cancellation plus `chunk_hold_ns` (…)" add: ", and no earlier than the earlier of its `ready` and the cancellation plus the preparation term, because a preparation that may have begun holds the owner's place on the link".
  - Add the new test names to the `*Test:*` line.
- **RM-14**: "A Replay radio's repeat (RM-28) is decided against RM-40's `start_floor`" → "… against RM-40's earliest start (`booking_floor`: the Stop term, the preparation, the device link, the upload and the lead)".
- **RM-4** table: a row after `tx_upload_fixed_ns`: `| \`radio.perf.tx_prepare_ns\` | int | no | reject | — | Replay terms: a booking's preparation before its upload, in nanoseconds (RM-40) |`. The `rm_04` test-table row (line 466): "the seventeen RM-4 instance-wide rows" → "the eighteen".
- **Other RM text:**
  - RM-7: "two more, …" → "three more, `radio.perf.tx_upload_bytes_per_s`, `radio.perf.tx_upload_fixed_ns` and `radio.perf.tx_prepare_ns`".
  - RM-29, second paragraph: add `radio.perf.tx_prepare_ns` to the declared keys.
  - RM-20: `replay?: { …, tx_issue_lead_ns, tx_prepare_ns }`, and "the four Replay keys'" → "the five".
  - RM-35 table: `radio.perf.tx_upload_fixed_ns` → `radio.perf.{tx_upload_fixed_ns,tx_prepare_ns}` in `LowerBound`.
  - No spec text states a worked floor (VERIFIED: no `15 094 737`, `20 378 948` or `15 095` under `design/`).
- **MR-43** (`design/09-mock-radio.md:251`): "The earliest start is RM-40's `start_floor` (MR-17), its terms read from …" → "The earliest start is RM-40's `booking_floor` (MR-17), its terms read from the stream's Replay Stop fact, the live bookings' uploads on its device, the bytes the repeat tiles to and the preparation term; the Mock models no preparation time of its own." Add the new Mock tests to its `*Test:*` line and `rp_c1_parity` to its parity list.
- **UR-21** (`design/18-uhd-radio.md`), Replay paragraph: no new text is needed (it cites RM-40). Add the UHD tests to its test line. **UR-28b**'s parity list (line 561) gains `rp_c1_parity_every_booking_adds_the_preparation_term_alike`.
- Changes rows, one per file, dated on landing, e.g. `| 2026-12-17 | RM-4, RM-7, RM-14, RM-20, RM-29, RM-35, RM-40 | #162 (owner, 2026-12-17): every Replay booking's upload is ready the declared preparation term \`radio.perf.tx_prepare_ns\` (2 ms, both links; bench 2026-12-15 row 5: 0.20–1.45 ms from receipt to upload start, with or without a value change) after its receipt and Stop bound, so its earliest start is 2 ms later; a cancel inside the preparation holds the link to its end | [#162](https://github.com/k3komatsu/Ez-SDRv4/issues/162) |`. MR-43 and UR-21/UR-28b get the same in one line each.
- Doc comments: no code cites KL-58's defect (VERIFIED by grep). Test doc comments that state a floor are updated with their test (test plan).

## KNOWN_LIMITATIONS.md KL-58 (owner wording; draft)

- Title: drop ", a repeat that changes transmit values can be late at its earliest start".
- Symptom:
  - "…the earliest start is the booking instant plus that sum (RM-14, RM-40)": the sum gains the term. "…when its upload, plus the 5 ms issue lead, plus the uploads before it…" → "when the 2 ms preparation, its upload, plus the 5 ms issue lead, plus the uploads before it…".
  - Replace the last sentence ("A Replay repeat that also changes transmit values … configure time.") with the one sentence: "A Replay booking's earliest start includes a 2 ms preparation term before its upload (`radio.perf.tx_prepare_ns`: the bench measured 0.20–1.37 ms from receipt to upload start without a value change and 1.13–1.45 ms with a ±0.5 MHz change, 2026-12-15, OBX and UBX, one port each, 10 MS/s, the host call only; LO settling and two channels were not measured, INFERRED within the term)."
- When, recomputed with the term:
  - "from about 188.6 million samples at 10 GbE and about 47.0 million samples at 1 GbE" → "188.4 million … about 47.0 million";
  - "2.841 s at 10 GbE and 11.323 s at 1 GbE" → "2.843 s … 11.325 s";
  - "37.1 ms at 10 GbE and 108.4 ms at 1 GbE" → "39.1 ms … 110.4 ms";
  - the Spec-byte thresholds (about 1.5 GB and 380 MB) stay;
  - drop the "For the values change: …" sentence.
- Workaround: "to at least the upload time plus 5 ms" → "to at least 2 ms plus the upload time plus 5 ms"; add `radio.perf.tx_prepare_ns` to the capabilities it names; drop the "For the values change: book …" sentence.
- Evidence: the `mr_17_s1_…` numbers become "17 095 000 ns … on time, 17 094 000 ns late by 737 ns, 0 late by 17 094 737 ns". The `replay_terms` list gains "preparation 2 ms". Replace the "For the values change: `begin` … no configure term" sentence with "the preparation term: RM-40, `bench/2026-12-15-8c3/README.md` row 5".
- Status: drop "For the values change: a known defect with a named fix stage …".

## Operation sequences

| # | Sequence (1 MS/s, 10 GbE, 1 000-sample repeat unless said) | Expected (both Providers) | Tag |
|---|---|---|---|
| S1 | first booking of a stream, no value, at the floor sample `k` = 17 095 (1 GbE 22 379), at `k − 1`, and untimed | on time at `k`. At `k − 1`, late by 737 ns (1 GbE 948): SendAsap moves it to `k`, DropAndFlag drops it, RejectAtPlan is a plan violation. Untimed: starts at `k` | VERIFIED that the owner prepares every booking (`tx.rs:500-582`) |
| S2 | a value, then a booking | the same floor as S1 (no extra term) | owner decision: one constant term |
| S3 | after a radiating Stop, a booking right after the bound | `bound + 2 ms + upload + lead` | VERIFIED (`begin` runs after the last repeat settles) |
| S4 | a Stop before issue (cancel), a rebooking | `max(receipt, link) + 2 ms`-based floor; the cancelled upload's hold as before | by the composition |
| S5 | one stream of two channels | one term | VERIFIED one owner, one `begin`; INFERRED 2 ms covers two front ends |
| S6 | two streams on one link: stream 1 booked behind stream 0 | stream 1 starts from stream 0's upload end; its own term is hidden by the link wait | by the composition |
| S7 | 10 GbE, two streams: stream 0's booking A delayed by a Stop bound, stream 1's B queued behind A, A cancelled inside its preparation, then C booked | the link is freed at A's `ready`, not at the cancel plus one chunk, so B ends later and C's floor follows | VERIFIED the owner holds its queue place during `begin` (`control.rs:888`, `tx.rs:543,639`); INFERRED the real preparation ends by its declared end |
| S8 | capabilities and the Manifest envelope | `radio.perf.tx_prepare_ns = 2 000 000` on both Providers and links; envelope `replay.tx_prepare_ns` | VERIFIED (one `Description`) |

**Mock vs UHD:** one constant in one shared composition, with no condition and no state, so the two decide identically. The UHD owner's measured preparation (≤ 1.45 ms) is under the declared bound.

## Refusals, state machine, hardware, mutation

- **Refusals:** none new, none changed. EA-16 is untouched. User-visible effects:
  - one new capability key and one new envelope member;
  - every Replay earliest start is 2 ms later, which changes `TIME_ERROR.late_by_ns` and SendAsap moves by 2 ms;
  - the KL-58 lead thresholds shift as above;
  - a cancel inside a preparation can hold the link longer on 10 GbE.
- **State machine:** nothing added on either Provider. Two fields are added to shared pure types (`Upload.prepare`, `BookingFloor.prepare_ticks`), and the rule stays in `ezsdr-radio`.
- **Hardware tests:** no bench (owner). The `hw_*` tests and their fake rehearsals use `booking_floor` as their oracle (`replay_run.rs:261`), so they follow the term. A hardware Run now books 2 ms later than before against the same oracle, so it gets more margin, not less.
- **Mutation rows:** the test plan lists I162-1 … I162-16. Existing anchors stay matched once: RP2C-20, RP1-23b, RP1-12f, RP2B-285/286/303/304, N47S4-21, RP1-19a/19b, RP2B-01, RP2C-19, RP2B-84 and RP2B-94 (prototype: their lines are verbatim). Existing rows whose **filters** assert a shifted literal still kill their mutant after the literal update; the implementer runs `remote_mutate.py all` before review (§9 step 6).
- **Ledger:** `mech: none — owner decision adding a declared term (KL-58's named defect); no failure mechanism repeated`.

## Owner

1. The name `radio.perf.tx_prepare_ns` (reason above). Rejected: `tx_configure_ns`, which reads as applying only to a booking that configures values.
2. The KL-58 wording above: the one sentence and the recomputed thresholds.
