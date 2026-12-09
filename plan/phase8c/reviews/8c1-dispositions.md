# Phase 8c step 8c-1 — reviews and dispositions (orchestrator, 2026-12-08 to 2026-12-09)

The step: the Vocabulary and the Mock for the Replay radio (selector `replay`): the pure rules in `ezsdr_radio::replay` (the DRAM plan, tiling, the upload term, the start floor, the Stop window, the device link schedule), the `Description` and envelope terms, the host radios' repeat limit of 4 294 967 295 / 1, and the Mock's Replay radio (upload floor, serialized uploads, one Replay Stop fact with its window, the refusals), RM-13/14/37/40 and MR-43. Design: [../01-replay.md](../01-replay.md), decisions [../01-replay-decisions.md](../01-replay-decisions.md). Brief [8c1-brief.md](8c1-brief.md), final test plan [8c1-test-plan.md](8c1-test-plan.md), Sol's reviews [8c1-sol-plan-review.md](8c1-sol-plan-review.md) and [8c1-sol-code-review.md](8c1-sol-code-review.md). Gate: [8c1-gate.json](8c1-gate.json). The Opus and Gemini review texts, the implementer's reports and the failing-first logs stay outside the repository; every adopted finding is below.

## Counts

Minor counts are given where a review states them; "n/s" is not stated as a number in the review's verdict.

| Round | Reviewer | Verdict | Major | Minor |
|---|---|---|---|---|
| test plan rev 1 | Sol 6.2 | FAIL | 8 | n/s |
| test plan rev 1 | Gemini 4 Neon | FAIL | 6 | n/s |
| test plan rev 2 re-check | Opus | FAIL | 3 | n/s |
| 1a | Opus | FAIL | 1 | n/s |
| 1a | Neon | FAIL | 1 | 7 |
| 1a fix | Opus | PASS (RP1-07 does not compile) | 0 | n/s |
| 1a fix | Neon | FAIL | 1 | 3 |
| 1b | Opus | FAIL | 1 | 9 |
| 1b | Neon | FAIL | 1 | 6 |
| 1b fix | Opus | FAIL (duplicate row ids) | 1 | 3 |
| 1c sitting 1 | Opus | PASS | 0 | 7 |
| 1c sitting 1 | Neon | FAIL | 2 | 5 |
| 1c sitting 1 fix | Opus | PASS (one row does not compile) | 0 | 4 |
| 1c sitting 1 fix | Neon | PASS | 0 | 5 |
| 1c sitting 2 | Opus | FAIL | 1 | 7 |
| 1c sitting 2 | Neon | FAIL | 2 | 6 |
| 1c sitting 2 fix | Opus | PASS | 0 | 3 |
| 1c sitting 2 fix | Neon | FAIL | 1 | 2 |
| 1c sitting 2 fix 2 | Opus | PASS | 0 | 2 |
| 1c sitting 2 fix 2 | Neon | PASS | 0 | 2 |
| step code review | Sol 6.2 | FAIL | 2 | 3 |
| Sol fix | Opus | PASS | 0 | 4 |
| Sol fix | Neon | FAIL | 3 | 2 |
| Sol fix 2 | Opus | PASS (rows broken) | 0 | 3 |
| Sol fix 2 | Neon | FAIL (rows broken) | 1 | 2 |
| Sol fix 3 | Neon | FAIL | 1 | 2 |
| Sol fix 4 | Opus | PASS | 0 | 2 |
| Sol fix 4 | Neon | PASS | 0 | 1 |

Gate (2026-12-09, base `cdcfede6`): PASS — fmt, 4 674 tests, clippy, rules, the UHD build and 1 101 tests, Python 3.14 and 3.9 (220 each), the end-to-end cases, and 4 974 of 4 975 mutation rows (the one left is the known survivor `phase7/G09`); [8c1-gate.json](8c1-gate.json). Before it, `TXPB3-40` (a UHD FakeDevice B3 rehearsal row the step does not touch) survived once in the round-4 impact rows and was killed on rerun; it has survived 2 of 47 recorded runs, a load-dependent kill, noted without a change.

## Findings by mechanism

Matched against [../../maintenance/failure-mechanisms.md](../../maintenance/failure-mechanisms.md); a review FAIL that is only a missing test or a stale copy of a rule is not counted (AGENTS §6). The label of a finding is the one the disposition recorded, or, where none was, the drafter's reading of the definition (the orchestrator may relabel).

| Mechanism | Findings | Which |
|---|---|---|
| `mech:stream-lifecycle-scattered` | 6 | 1c sitting 1 Neon M1 (a booking's frozen `upload_end` read as the link's state); 1c sitting 2 Neon M1 and its re-check Opus m1 / Neon M1 (a Stop's bound, cut and busy end held apart, so a second Stop shortened the busy end; two findings); Sol S1 and Neon M1 (a record settled at a Stop's planned cut and not revisited by a loss: samples, then blocks, end and `stats`); the Stop-then-loss switch (Opus m3: a row settled `applied` at the Stop, not revisited by a loss) |
| `mech:radio-rule-implemented-twice` | 4 | 1a M1 (the rounding of the earliest start left to each caller; both reviewers); 1c sitting 1 Neon M2 (the Stop bound rounded before the sum); Sol S3 (the host's five-sample margin and a second copy of the cut on the Replay Stop precheck); the round-3 Neon major (the switch re-settle written by a second writer beside `write_settled`, by raw sample tick) |
| `mech:failure-collapsed-into-value` | 2 | Sol S2 and Neon M2 (an overflowing earliest start saturated to `i64::MAX` and booked as on time; the receipt and final snaps saturated) |
| none | the rest | design gaps and omissions of the plans (N5/N6/S7 wording, zero-port layouts, Python acceptance), the leftover P704, mutation rows that did not compile or anchor (RP1-07, RP1-22b/e, RP1-23b, duplicate ids), spec wording and Test lines |

`stream-lifecycle-scattered` reached three findings in the step (Sol S1, Neon M1, the Stop-then-loss switch, after 1c's three). Each was fixed as a local application of the mechanism's existing answer (one settlement every exit reaches: `Bookings` and `write_settled` settle a switch, one `ReplayStop` fact holds a Stop's bound, cut and busy end, `settle_records_to` cuts the record the way `cut_segments` cuts the signal), so no new design note was written (decided by the orchestrator; see [failure-mechanisms.md](../../maintenance/failure-mechanisms.md)).

## Owner decisions

- 2026-12-08 (O1, O2, O3), recorded in [../01-replay-decisions.md](../01-replay-decisions.md): uploads on one device link are serialized in booking order; the four published keys and the envelope's `replay` object; a Stop exactly at the issue instant radiates.
- 2026-12-09, the T0 premise refuted by the 1c sitting 2 reviews (an `x3xx` start lead is at least 2 s, so no booking arrives before the transmit clock's origin, MR-11 / UR-15 / RM-25 / UR-13): an upload starts at the booking's receipt (RM-14, RM-40 drop the T0-specific sentences), and KL-58 is rescoped to the waveforms whose upload plus the 5 ms issue lead exceeds the start lead (workaround: raise `ezsdr.time.start_lead_ns`). [../01-replay.md](../01-replay.md) §12 records the morning decision as superseded.

## Orchestrator decisions (not user-visible; the owner may reverse any)

One line: adopting every finding of both reviewers unless noted; the shared `start_floor` (one function for placement and the late decision); the link schedule and cancel rule as pure functions in `ezsdr_radio::replay` with pruning; one `ReplayStop` fact per stream; the Stop precheck and the unissued edge as pure functions; the settle of burst records and switch rows through `settle_records_to` and `Bookings` (no second writer); rejecting the `x3xx::tx_rates` sweep, the `word_bytes == 0` guard and the alignment checks on the profile's constants; no new design note for the lifecycle mechanism; a second-stream link test added once Neon refuted its unobservability.

## Gate

Placeholder: the gate's result and its [8c1-gate.json](8c1-gate.json) are added by the orchestrator when the gate closes.

---

## Test plan rev 1 (Sol 6.2, Gemini 4 Neon; owner O1–O3)

## 8c-1 test plan rev 1 — dispositions (orchestrator, 2026-12-08)

Reviews: Sol 6.2 (`sol-plan-review.md`, FAIL, 8 majors), Gemini 4 Neon (`neon-plan-review.md`, FAIL, 6 majors, minors). They overlap; every finding is adopted unless noted. Items marked **owner** wait for the owner; write rev 2 with the recommendation and mark the place `[OWNER PENDING: …]`.

### Decided by the orchestrator
- **Start after a Stop (Sol M1, Neon M1):** floor = `max(decided, Stop bound)` + upload + max(device lead, issue lead), rounded up to the transmit lattice; one shared pure function; the floor applies to placement **and** to the late-policy decision. Tests pin the sample before the floor and the sample at it, an already-cleared Stop adds nothing, and Neon's sequence B (`at` between B and the floor, `SendAsap` and `DropAndFlag`).
- **The Replay Stop bound is exactly W(rate) = T + N/rate (Sol M5, Neon M2C, Neon OQ3):** the owner's decision; no host `+5` samples. The radiated payload is cut at the exclusive `s + W` (the sample at the cut is absent); the next booking's boundary is a separate value. Adapt the overflow test (`s = i64::MAX − 20 ms` on the 1 GHz root) so a stale host window would accept a Stop that must be refused with its Action id.
- **Stop wiring (Neon M2):** a Stop before issue cancels with no Stop region and no busy end (Neon M2B: a follow-up `UpdateParameter` and repeat right after it are accepted); a Stop after issue radiates to `s + W`, not `s + issue lead` (M2A); the 32-sample held-repeat margin of `segment::handed_end` does not shift the Replay issue edge. Test RM-21's `UpdateParameter` refusal inside `(s, s + W)` and acceptance at `s + W`.
- **S7 (Sol M3):** Stop at `now + 1 ms` during the upload; silence through and past the target; the cancellation row; rebooking the same hash pays its own upload.
- **F2 (Neon M3):** probe `at` values between `s + host bound + lead + upload` and `s + W(rate) + lead + upload` per rate, so a mutant keeping the host window fails.
- **Upload summed over the stream's ports, per stream W (Neon M4):** Mock-level two-channel test at the exact upload boundary, a Mock-caller row; two TX streams at different rates each get their own W.
- **Zero TX channels (Sol M7, Neon M5):** `replay: true` with no TX channel on a device gives that device no Replay share and no refusal; an RX-only binding with `replay: true` is accepted and behaves as a host radio for receive (no new refusal); `plan_dram` gets a dedicated variant for "no channels" instead of `PortsExceeded { needed: 0 }`; the description builder never takes `.min()` of an empty set.
- **N5 parts (Sol M4, Neon minor 1):** whole words; exact coverage, alignment, the decided count k = ⌈period / 1 s⌉, one-word balance (longer parts first); duration bounds allow one word; guards for len 0, odd len, rate 0 and W < k.
- **S1 waveform content (Sol M6):** a non-constant waveform through channel mode, phase checked across a block boundary and the period wrap.
- **Refusals reach the user (Sol M8):** assert the dispatched Action id and an actionable reason (the alignment or the sample limit for S3/S4); a Session-path assertion that a Replay refusal raises `Rejected` in Python; EA-16's `use switch` advice and post-Stop start promise amended where they apply to Replay.
- **Issue lead is a declared timing key** (Sol Q2, Neon OQ2): the decision log (Q6) makes it a declared timing value; its value is the owner's 5 ms for every rate and port count. RM-35 direction `LowerBound`.
- **Sub-steps green (Neon M6, Sol staging):** `mr_16_burst_refusals`, `mock_radio.rs:724-725` and `mock_layout.rs:474` in 1b's audit and fixed there; N6 moves with Stop; the selector is enabled when both behaviours are wired; KL-16 in 1b; S4A-07/S4A-08 retired or retargeted in 1b; `--features uhd --no-run` for the hardware target; RM-7's admission sentence defers to RM-32.
- **Arithmetic (Sol and Neon minors):** rp_04 32 776 B (4 097 words); rp_09 uses a fractional ratio (e.g. 10/3) to kill floor-vs-ceil; mr_17_s2 late by 737 ns; F3 17 242 samples; MR-43 in the spec table; the renamed parity test's citation in RM-35; the audit gains `measurement.rs:100-106` and the archived records; line-number slips.
- Q4 (sum over the stream's ports): sound; its justification restated (a stream cannot span devices, RM-39). Q5, Q7, Q8, Q9 (with the corrected formula): adopted. Q10: booking-overlap refusals preserved; upload lateness goes to late policy. K = 4096 words stays provisional in the spec and the record.

### Owner (asked one at a time)
- **O1 — two separate repeat bookings on one device link (Sol M2):** recommendation: uploads on one device link are serialized in booking order; a booking's earliest start counts every upload booked before it on that link and not yet finished. Test on the Mock (two single-port 64 MiB repeats on 1 GbE for the same target: the second moves or drops) and one two-channel repeat at its exact upload boundary.
- **O2 — key names and the Manifest shape (Sol Q1):** the published names of the new keys (U, C, N, issue lead) and where the Replay terms appear in the envelope/Manifest.
- **O3 — a Stop exactly at the issue instant (Sol Q6):** recommendation: it radiates (treated as after issue), recorded like F5.

### Owner decisions (2026-12-08, all "ok", recorded in plan/phase8c/01-replay-decisions.md)
- O1: uploads on one device link serialized in booking order (as recommended).
- O2: the four keys and the envelope `replay` object as in test-plan.md §10.
- O3: a Stop exactly at the issue instant radiates (as recommended).


---

## Sub-step 1a (Opus, Neon)

## 8c-1a sub-step review dispositions (Opus `opus-1a-review.md` FAIL, Neon `neon-1a-review.md` FAIL; rows 25/25 killed) — decided by the orchestrator

### Major (both reviewers): M1, the rounding of the earliest start is left to each caller — adopted (`mech:radio-rule-implemented-twice`)
One shared helper in `ezsdr_radio::replay` takes the stream's clock as `ordinary_k` does (`at_or_after`, `instant`) and returns both values every caller needs:
- `floor` (root ticks, unrounded) = `max(instant(at_or_after(decided)), stop_bound, link_free_at) + upload_ticks + lead_ticks`, saturating — `decided` snapped to the sample at or after it, as the ordinary path's `decided_tx` is (`mock-radio lib.rs:1770`); the Stop bound and the link-free time enter unrounded;
- `k` = `at_or_after(floor)`, the one lattice sample used for placement and the on-time check.
`late_by` is the shortfall against the unrounded `floor` (737 ns in `mr_17_s2`), as the ordinary path's `LatePolicy::decide(decided_tx, lead)` measures it today; for an `at` on the lattice, `at >= floor` iff `at >= k`, so the verdict is one. RM-40 states this in one sentence. The upload's ns → ticks conversion stays with the caller (rounded up), like the device lead.
Tests (failing-first: write them against the current code, record that they fail, then fix): `rp_10` with a lattice closure (1 MS/s, 1 GHz root), off-lattice `decided` = 100 (k = sample 15 096) and off-lattice `link_free_at` = 103 301 137 (round-last: floor 211 602 274, k = 211 603), with hand-computed literals; RP1-22's mutants now (lead dropped after the bound; `max(B, decided + …)`; a cleared Stop delays; snapping removed; rounding applied before the sum).

### Minors
Adopted:
- key names in `ReplayTerms` docs → `radio.perf.tx_upload_bytes_per_s` / `radio.perf.tx_upload_fixed_ns` (both);
- `replay_terms`: the two link-independent constants written once (Neon m2); rows retargeted so both link speeds are covered (Opus: RP1-12i/j or the factoring);
- missing rows: RP1-03 `NoChannels` → `PortsExceeded`; RP1-06 zero/over-share accepted; RP1-11 guard `words < k`; `>=` → `>` at `replay.rs:67`; `share_bytes == 0`; `rx_span_ticks`'s `div_ceil` → `/` (killed by `rp_09`'s 10/3);
- overflow: `tx + rx` in `u64`; `upload_bytes` with `checked_mul`;
- `word_bytes == 0` guard: dropped (unreachable from `REPLAY_WORD_BYTES`, a caller bug); no alignment checks on `mem_bytes`/`word_bytes` (inputs are the profile's constants, pinned by `rp_12`) — Neon m4's alignment part rejected for that reason;
- the vacuous loop at `tests/replay.rs:149-152`: compute `w` through `stop_window_ticks` or drop it; add the 1 GbE 1 MS/s bench maximum (79.8 ms) if it is computed;
- `rp_11`: a `< 1 s` period case (500 000 at 1 MS/s → one part);
- remove the `channels.rs:909-910` edit;
- the tiling target written "K words (8192 samples)" in `replay.rs:78`, `x3xx.rs:477`, RM-40;
- RM-40: no date in the rule (conditions stay, with rates/sizes/trials pointing to the decision record), M1 sentence, K wording;
- `Region`/`Part`: one span type, the unit documented at each use;
- `Dram::max_repeat_samples` → `repeat_max_samples`;
- `stop_window_ticks(ratio)` vs `sub_period_parts(rate)`: name the parameters `ticks_per_sample` / `samples_per_s` in signature and doc (no new type).
Not adopted: `x3xx::tx_rates` monotonicity sweep (Neon m7; not a rule 1a adds). Noted for the 1b reviewer: `repeat_max_samples` is not yet the published value until 1b.

### Fix round re-checks (Opus `opus-1a-fix-review.md` PASS, Neon `neon-1a-fix-review.md` FAIL on RP1-07 only; rows 40/41, RP1-07 a compile error) — decided by the orchestrator
Adopted: RP1-07's replacement returns an `Option` (`t.checked_mul(4)`), killed by `rp_06`; RM-40 and the `start_floor` doc say `upload` and `lead` are root ticks each rounded up from ns; RM-40's `ratio`/`rate` → `ticks_per_sample`/`samples_per_s`; one assertion that `start_floor(d, None, None, lead, 0, ..).k == ordinary_k(d, lead, ..)` over a few `d` (Opus N2); `rp_09` binds the computed window and compares it with the bench value; `rp_10`'s off-lattice Stop bound uses a remainder that also moves `k` (e.g. 84_752_200). Carried to the 1c brief: Opus N1 — `late_by` is the target's exact instant against `floor`, rounded toward more lateness (3 MS/s on 1 GHz: `floor` 667, target sample 2 is late by 1 ns, not 0).


---

## Sub-step 1b (Opus, Neon)

## 8c-1b sub-step review dispositions (Opus `opus-1b-review.md` FAIL 1 major + 9 minors; Neon `neon-1b-review.md` FAIL 1 major + 6 minors) — decided by the orchestrator

### Major (both): P704 survives — adopted
Since 1b both Providers build one `Description::new`, so the UHD branch of `check_comparison` (`crates/ezsdr-acceptance/tests/measurements.rs`) is unreachable. Collapse the acceptance comparison to one description (delete the unreachable UHD branch) and retire P704 as made obsolete (leftover, AGENTS §9 maintainability 4); add P704 to the audit table in the report.

### Minors
Adopted:
- RM-7's transmit-sum sentence defers to RM-32 (Opus m2, Neon m1); RM-6/RM-7 say the Replay keys are in the envelope's separate `replay` object (Opus m9);
- RM-11 "as KL-16 lists": make it true or drop the clause (Opus m3);
- stale design texts: UR-9 table row and the "Only these values are the Module's" list (`18-uhd-radio.md:272-276`), U10 (`18:643`), RM-35 "with each Provider's terms" (`07:370`), `07:431` thirteen → the actual RM-4 row count, `09:205` MR-32's Test text, `09:311` `mr_16_burst_refusals` text, `07:164` RM-13's repeat-limit test citation (state that the refusal is unreachable on a host radio and is tested in 1c) (Opus m4, m5; Neon m2);
- rename the two tests that now test something else, through `renames.txt` (Opus m6, Neon m3), and fix the stale comment at `mock_channel.rs:464-468`;
- put the removed MR-32 refusal-order case into the 1c test list: record it in the report for the orchestrator to carry to the 1c brief (Opus m7);
- RP1-29b: drop the doc comment from its anchor (Opus m8);
- `Profile::envelope` delegates to `self.description.envelope()` (Neon m4);
- rows: RP1-13 guard → `if false` (never skipping TX on a Replay radio); rows for `TX_UPLOAD_FIXED_NS` and `TX_STOP_HELD_SAMPLES` in `profile_value` (Neon m5);
- verification: run the four crates' tests together after the last change, and the Python suites (3.14 and 3.9) since schemas and payloads changed (Neon m6).
Not adopted: Opus m1 (refuse a device with more transmit channels than the Replay ports instead of dropping it): unreachable with every admitted layout (Neon N1 traced `x3xx.rs:279-284`), and the `shortcut:` comment names the upgrade point; carried to D9 (receive counted) as a note.
Note for the gate: `--renames renames.txt` whenever `--base` predates 1b.

### Fix round re-check (Opus `opus-1b-fix-review.md` FAIL: duplicate row ids) — decided by the orchestrator
Adopted: the two new `profile_value` rows get fresh ids (RP1-14j, RP1-14k); RM-13's "(the repeat limits are each Provider's own)" corrected; the RM-35 sentence at `07:370` rewritten; RP1-13's name says what its mutant now does. The test name `fake_source_is_rejected_by_both_providers_only_for_source` stays (still true). A `rules.py` id-uniqueness check: not in this step (tooling; noted for a later maintenance item). Carried to the 1c brief: the MR-32 refusal-order case and RM-13's repeat-limit refusal on a Replay radio.


---

## Sub-step 1c, sitting 1 (Opus, Neon)

## 8c-1c sitting 1 review dispositions (Opus `opus-1c1-review.md` PASS 7 minors 4 notes; Neon `neon-1c1-review.md` FAIL 2 majors 5 minors) — decided by the orchestrator
Majors (Neon), adopted, each with a failing-first test (show the assertion failing on the current code):
- M1 (`mech:stream-lifecycle-scattered`): `HeldBurst.upload_end` freezes earlier bookings' uploads; derive the device link schedule from the live bookings' own upload durations in booking order, and a booking cancelled mid-upload holds the link only until the cancel instant (no queued upload starts before `now`). Add Neon's "cancel the first while the second is live" sequence to `mr_16_o1_*`.
- M2 (`mech:radio-rule-implemented-twice`): store the unrounded `now + W` as `stop_bound` (RM-40: rounded once at the end, in `start_floor`); off-lattice and 200e6/7 cases in `mr_16_n6a`. Opus m3's text point follows: MR-43 says the bound is `s + W`, unrounded.
Minors adopted: Opus m1 rows (N1 `v_floor`→`v_of` at `lib.rs:1898`; the MR-32 refusal-order row with `old`/`old2`), m2 (an odd-length switch in S6), m4 (move the rules both Providers follow from MR-43 into RM-13/14/15/16/37 per plan §5; keep MR-43 for the Mock's mechanism), m5 (the late-against-floor rule into `ezsdr_radio::replay`, one function both Providers call), m6 (S6 record unchanged; RX-only receive unchanged), m7 (MR-43 wording); Neon's minors as stated in its file unless they contradict the above (list any rejected with reason).
Notes: Opus n1 (aborting an upload in flight is INFERRED; 8c-2b must make it true) → plan §8; n3 → sitting 2; n2 → owner question (pending).

### Fix re-checks (Opus `opus-1c1-fix-review.md` PASS 4 minors; Neon `neon-1c1-fix-review.md` PASS 5 minors) — decided by the orchestrator
Adopt all minors of both: RM-40's cancelled-upload sentence (Opus m1, with its `(150, 314_904)` test case), RP1-23b must compile (`replay_floor.filter(|_| false)`), a row for dropping the "no earlier than the cancel" step and RP1-28e's name (m3), RM-40's Test line, the `rp_11` prefix clash, the stateful rules out of RM-40's "pure rules" (to RM-15/RM-16 or reword) (m4); Neon's five as stated in its file. Neon m2 of the first review stays open for sitting 2.


---

## Sub-step 1c, sitting 2 (Opus, Neon)

## 1c sitting 2 review dispositions (Opus `opus-1c2-review.md` FAIL 1 major 7 minor; Neon `neon-1c2-review.md` FAIL 2 major 6 minor 3 notes) — decided by the orchestrator unless marked owner

### Waiting for the owner (do not touch in this round)
- Opus M1 / Neon m1 (the T0 premise refuted: an x3xx start lead is ≥ 2 s, MR-11 / UR-15; no booking arrives before the transmit clock's origin, RM-25 / UR-13): brought back to the owner 2026-12-09 with the recommendation to keep KL-58 rescoped to waveforms whose upload plus 5 ms exceeds the start lead, and to drop the T0-specific sentences from RM-14 / RM-40. KL-58, RM-14's and RM-40's T0 wording, `plan/phase8c/01-replay.md`'s decision record and the `mr_17_t0_…` test wait for that answer.

### Adopted now
- Neon M1 (major): a second Stop (or a Stop before issue) inside a radiating Stop's `W` window shortens the busy end and lets `UpdateParameter` through while still radiating. One Replay Stop fact on `TxStream`, domain-scoped, never moved earlier by a later Stop (Opus n3 / Neon n3); `s + W` computed once (Opus m6, Neon m6). Failing-first tests for both variants of Neon's sequence (second Stop; second Stop cancelling an unissued R2) and a row.
- Neon M2 = Opus m1: the parking block in `stop_tx` is dead code — remove it and its MR-25 sentence; retarget RP1-27 to a live S7 check (Neon's suggestion, killed by `mr_25_s7a`).
- Opus m2: the link schedule and the cancel rule move into pure functions in `ezsdr_radio::replay` (one rule for 8c-2b), with unit tests; Opus m3 / Neon n3: prune uploads that ended before `now` (no growth over a Session), with a test that the schedule is unchanged by pruning.
- Neon m2: `start_floor`'s `at_or_after` for `decided` — make the floor's arithmetic independent of a clamped or unclamped closure (or document the caller's contract in RM-40 and test both), so 8c-2b cannot raise or lose time silently.
- Opus m4, m5; Neon m3 (MR-16, MR-3, Test lines of MR-17/25/32/42 and RM-37, EA-16's in-flight-window sentence and `switch(x)` row, RM-13's "after RM-13's shape checks"); Neon m4 (the deferred sitting-1 assertions: the harness exists — `Rig { devices: 2 }`, `Harness::new`); Neon m5 (F5 sample-index checks and `BurstEnd::Stop`, `B == cut`, S7a's rejected row, the refused Stop's Run goes on, F2 in both stream orders, `UpdateParameter` refused while booked and while radiating); Neon m6 (RP1-21's third mutant). Opus m7: the carried-forward items are recorded in the report.

### Fix re-checks (Opus `opus-1c2-fix-review.md` PASS 3 minor 3 notes; Neon `neon-1c2-fix-review.md` FAIL 1 major) — decided by the orchestrator
- Neon M1 = Opus m1 (major: the second-Stop mechanism remains in `[s1 + W, instant(cut1))`, up to a sample period, and at off-lattice `W` even for an aligned Stop): hold one domain-scoped Replay Stop fact on `TxStream` (domain, unrounded bound, cut, busy end `instant(cut)`), updated by `max` on radiating Stops; `stop_bound` and `stop_cut` become one (Opus n3 / Neon n3 again); the non-radiating fallback keeps it while `busy_until > now` and only on a hand-over (Neon n1). Failing-first tests: Opus's `stopped_at(T0 + 20_000_500)` sequence and Neon's off-lattice one at 200e6/7; a row.
- Opus m2 (`rig.events()` read twice in the R2 guard), m3 / Neon n2 (EA-16's Stop-before-issue half); Neon m1 (the misplaced Test lines of MR-16/17, MR-25/30, MR-32/33, MR-42/43, MR-3's test name in prose, MR-43's missing test, RM-40's comma), Neon m2 (`start_floor`'s rustdoc names the at_or_after contract; `rp_10` asserts `.k`). Opus n1 stays with the owner's T0 answer and the 8c-2b brief.

### Owner (2026-12-09), on the refuted T0 premise
KL-58 stays, rescoped: a repeat at T0 on a Replay radio is late only when its upload plus the 5 ms issue lead (plus earlier uploads on the same device link) exceeds the start lead (≥ 2 s on an x3xx, MR-11 / UR-15); workaround: raise `ezsdr.time.start_lead_ns` by that much; a table for the sizes where it bites (one port: about 760 MB at 10 GbE, about 190 MB at 1 GbE; the largest allowed waveform on both). RM-14 / RM-40 drop the T0-specific sentences and keep only the general rule (an upload starts when its booking is received). `plan/phase8c/01-replay.md` records the morning decision as superseded by this one, with the reason. `mr_17_t0_…` is renamed to what it tests (an S1 variant) or replaced by a Spec Run end-to-end test of the large-waveform case on the Mock (a start lead of 2 s, a waveform whose upload exceeds it: late; with the lead raised: on time).

### Second re-checks (Opus `opus-1c2-fix2-review.md` PASS 2 minor 4 notes; Neon `neon-1c2-fix2-review.md` PASS 2 minor 2 notes) — decided by the orchestrator
Adopt: Opus m1 (drop RM-40's unreachable "not raised to the origin" clause, the `lib.rs:1958` comment, reword RM-40's Test line and `01-replay.md:566`, the `replay.rs:718` "at T0" comment); Opus m2 and Neon m2 (KL-58: one byte unit per case — upload bytes at 4 B a sample vs a Spec's waveform bytes — "half on two ports" in samples, "no other channel on the Replay block", and every start lead rounded up, never down); Neon m1 = Opus note (the cut held once: `stop_cut` derived from `ReplayStop` on a Replay stream, or the reason both are needed written beside them; `replay_stop` updated by `max` or the reason plain assignment suffices in a comment).


---

## Sol's code review of the step, and its re-check rounds (Opus, Neon)

## 8c-1 code review dispositions (Sol `sol-code-review.md` FAIL 2 major 3 minor; full lists before it 4960/4961, G09 known) — decided by the orchestrator
Majors, each as a failing-first test from Sol's sequence, with a row:
- S1: a `device_lost` inside a Replay Stop's window — the finalized `BurstRecord` keeps the planned cut's count (94 752) while the signal stops at the loss (30 000). The record settles to the effective end (the loss cuts the record as it cuts the signal, MR-20); the Manifest count equals the loopback span.
- S2: the start floor saturating at `i64::MAX` judges an impossible upload on time and reserves the stream. The floor's arithmetic is checked in `ezsdr_radio::replay` (overflow is an error, not a saturation), and a booking whose floor does not fit is refused (RM-13's form, the Action's id) before it reserves the link or the stream; the transmit-value update at the same instant is not refused as busy.
Minors adopted:
- S3: the Replay Stop precheck without the host's five-sample margin: checked Replay Stop arithmetic (`s + W`, its cut, the issue-edge comparison) as pure functions in `ezsdr_radio::replay`, the Mock calling them; a test at the exact fitting boundary `b - W`; the cut held once (`replay_stop.cut` or `stop_cut.sample`, not both) — this supersedes the earlier "keep both with a comment".
- S4: RM-40 states the rounding once (the receipt snapped to the next transmit sample, then the upload, the Stop bound and earlier uploads, rounded once, as the code and `rp_10` do); bench provenance moves to the Changes record; MR-43 cites RM-40's formula and describes only the Mock's mechanism.
- S5: the shorter anchors for RP1-12, RP1-15, RP1-20, RP1-P1 and RP1-33 (each must still anchor once and produce the same program).

### Re-checks (Opus `opus-sol-fix-review.md` PASS 4 minor; Neon `neon-sol-fix-review.md` FAIL 3 major 2 minor) — decided by the orchestrator
- Neon M1 = Opus m1, m2, m4 (S1 incomplete): a record settled by a loss is true in every field — `blocks` recomputed from the waveform length and the block length (or MR-20 says what `blocks` counts, but then it must not exceed `samples`: recompute), `end = Stop` when the loss cut it, a record with nothing radiated removed, `stats.tx_blocks` reduced to match; the host path's Stop-then-loss case tested; MR-20 carries the rule (RM-40 cites it, DA-1) and MR-42's "no loss can follow a Mock Stop" corrected, with the switch-row case (a switch between the loss and the Stop's cut) either tested or filed as an issue with its sequence. Failing-first tests for Neon's sequences A and B and the host case.
- Neon M2 (S2 incomplete): `start_floor` takes fallible snaps (`Fn(i64) -> Option<i64>`, as `stop_reach` does) and checks the receipt snap, the sum and the final snap; `rp_10` pins `b`, `b + 1` and each overflow point, and its saturating `i64::MAX` assertion goes; RM-40's text follows.
- Neon M3 = Opus m3: the Mock test reproduces the booking Sol named (Neon's reachable sequence: 1.4 GHz root, 200 MS/s, `k_max` at `i64::MAX`): before the fix the impossible upload books and a transmit-value update is refused as busy; after it, `COMMAND_REJECTED` with the Action id, the stream and the link free (a second stream on the device books without delay). RP1-37 killed by it, its doc comment true.
- Minors: `link_schedule` checked (or a comment why accepted bookings cannot overflow, with the pure callers' contract); MR-20's Test line names the new loss tests.
- The second-stream link check: not observable at that instant (any second upload passes the clock's end either way); the M3 test's stream-busy assertion fails against the saturating floor — accepted by the orchestrator.

### Round-2 re-check (Opus `opus-sol-fix2-review.md`: code and spec PASS, three rows broken) — decided by the orchestrator
- RP1-22b and RP1-22e do not compile after the fallible snaps: rewrite them to keep each mutation's intent (Opus gives the forms), each anchoring once.
- RP1-45 is equivalent inside `rp_10`: add the case Opus names (a snap returning `None` while `instant(i64::MAX)` has a value, on a one-tick lattice) so it dies, or retire it with the reason.
- MR-42's new sentence (a switch boundary between the loss and the Stop's cut): fix it in this step, not as an issue — the Stop-then-loss settle goes through the same rule as a loss with no Stop, so the switch row ends `cancelled` as it does without the Stop; a failing-first test from Opus's host sequence. Mechanism: `stream-lifecycle-scattered` (a record settled at Stop not revisited by a later loss), a local application of the mechanism's existing answer (one settlement every exit reaches); recorded at the gate, no new design note.
- Opus's note: the round-2 log line about the stream-busy assertion is corrected in the report.
- Neon round-2 re-check (`neon-sol-fix2-review.md` FAIL on the same three rows as Opus): its minor refutes the 'unobservable' premise of the second-stream link check — re-decided by the orchestrator: add Neon's sequence (s0 a 100 000-sample repeat refused at k_max, s1 a 2-sample repeat on time on the same device link) as a test, failing-first against the saturating floor if it can, with a row.

### Round-3 re-check (Neon `neon-sol-fix3-review.md` FAIL 1 major 2 minor) — decided by the orchestrator
- Major (adopted): the Stop-then-loss switch fix matched `switches` rows by raw sample tick in `settle_records_to`, a second writer beside `staging::write_settled`; two streams (or one stream across a SampleClock change) with the same sample number make an unrelated `applied` switch `cancelled`. Remove that code; the Stop-then-loss settle goes through `Bookings` (a switch settled at the Stop stays in the book until its boundary, and a later loss re-runs `settle_halted` and writes through `write_settled` by ActionId). Neon's two-stream sequence as a failing-first test (an `applied` switch on s0 untouched by an unradiated burst at the same sample on s1); keep the MR-42 test; retarget RP1-46 to the shared path.
- Minors: correct the report's MR-20 claim (or name the test there); name the second-stream link test in RM-40's and MR-43's Test lines.

### Round-4 re-checks (Opus `opus-sol-fix4-review.md` PASS 2 minor; Neon `neon-sol-fix4-review.md` PASS 1 minor) — decided by the orchestrator
- Opus m1: name `c2_record_a_loss_before_b_after_the_manifest_write_cancels_the_switch_a_stop_held` on RM-37's Test line.
- Opus m2: the two-stream test also asserts s1's burst record was removed by the loss.
- Neon m1: `Bookings::lose` revisits `early` as `halt_played` does (one rule for both entry points), with a pure test; unreachable in either Provider today.
- MR-20's doubled "and".
No further re-check (minors only); the gate runs every row.

