# 8b-3 — dispositions of every review (orchestrator unless marked owner)

---- plan-dispositions.md

# 8b-3 test plan v1 — dispositions of Sol's review (sol-plan.md; orchestrator 2026-12-01)

All findings adopted. They amend test-plan.md and bind phase B. Decided by the orchestrator unless marked (owner).

## The rule (M1, M2, M3 together)

**M1 — the follower change-wait is not reset evidence (adopted; it changes P1/P3).** With value 0 a retry's baseline can already be 0 (R6: a delayed follower reset at edge 3, `pre[1] = 0`, the correct reset at edge 4 is invisible). Settled rule, replacing "latch changed" as a pass condition:
- **Per-device reset evidence is the device's `time_now`**, read inside device 0's bracket `[ta, tb]` after the set edge: every device's time must lie in `[0, NEW_TIME_MAX)` and within `BOUND` of device 0's bracket, plus device 0's latch `a == b == 0` and every follower's latch `== 0`. A device whose arm did not apply (no PPS, late arm, independent count) has a `time_now` from its open or from another edge, ≥ 1 s away from device 0's — refused. The reset value 0 of a latch with no PPS cannot pass, because that device's `time_now` was never reset.
- **The follower latch change is kept only as a diagnostic** for the reason text (`no PPS edge on device <i>`), never as a pass/void condition. Say exactly when it is read and what the reason is when it did not change and when it did.
- Sequences R6 and R9 (and a healthy first attempt whose follower baseline read lands just after the set edge) are tests with exact attempt counts.

**M2 — bound the read window by the edge's bracket, not by when the change was seen (adopted).** Track `lo` = the start of the last poll that still saw the old latch and `hi` = the end of the poll that saw the new one (as `tests/common/pps.rs` does). The set edge `E` lies in `(lo, hi]`. A bracket `hi − lo` wider than a bound (≤ 100 ms, like pps.rs `MAX_BRACKET`) voids the attempt. The verification reads must all end before `lo + 1 s − margin` (the earliest instant the next edge can come), else void. Test: a delayed latch observation (a stalled poll) and a verification call that returns after its deadline — both void, neither judged as a failed arm. Write the poll deadlines and the time spent inside UHD calls separately in §3.4 (UHD's Ethernet control read can wait 1 s per try, `x300_fw_ctrl.cpp:131-158`).

**M3 — the check cannot catch a follower on an independent PPS within `BOUND` (adopted as a stated limit).** UR-7a states the preconditions (one PPS and one 10 MHz, coherent, distributed to every device; what the check catches and what it does not). Add a test pinning today's behaviour: a follower whose PPS edge is offset by 5 ms passes (documented limit), and one offset by more than `BOUND` is refused. **`BOUND` stays 10 ms (the design's value)**; whether to tighten it is an owner question the orchestrator raises separately — keep it one named constant so the answer is a one-line change and its two-sided test moves with it.

## Tests and rig (M4, M5, M6)

- **M4** Rig: use the existing absolute `sleep_to` / `drive` pattern (`device.rs:4821`) and compute every expected instant from a recorded start, never from `manual()`'s creation. R12: inject the failure on the verification call itself (a call-ordinal fault or the `slow_next_read`-style knob) and assert that call was reached.
- **M5** `time_check` reaches the Manifest also when the Run is refused at `prepare` (materialize the `Bundle`'s record before `cleanup`'s early return, `provider/mod.rs:863`); tests: a failed-prepare Manifest and a clean finish. Extend the server reopen test (`crates/ezsdr-server/tests/protocol.rs:1753`) with external PPS on the replacement: its Manifest carries the reopen reason and the replacement's `time_check`. Keep one canonical record (the `Bundle`'s), rendered into the row.
- **M6** A4: arm a distinct non-zero value and observe the pending state directly. All-void exhaustion: exact arm count (3) and refusal. Drop the V3 mutation (equivalent once `a == 0`). R15: a finite poll-call budget that fails by assertion inside the unit test (the integration watchdog does not cover unit tests).

## Minors (all adopted)
- D1's root bound: tighten to the first attempt's real span; D3 gets D1's fresh follower comparison; rehearse the actual verdict on both sides; D2's informational edge reads get a finite exit if PPS disappears. R10 renamed to what it exercises (a wide bracket) and a real crossed-edge sequence added.
- Spec: UR-7a split into short normative rules with exact test names; the healthy-cost sentence includes the 10 ms settle; UR-2 does not group `stream_device` (returns `Option`) with the stamping methods; EA-16's single-device explanation updated; UR-33's leftover `set_time_zero(true)` test note removed. Mutation rows: retarget N8B2A-22 in 3a if `ArmLate` changes its anchored expression; retire N8B3C-20 in 3d with the `true` branch; check anchors against each sub-step's actual diff.
- Maintainability: share the per-device routing between the solo trait calls and the indexed `Bundle` calls (one helper), so the two cannot route differently.

## Owner items (unchanged; asked one at a time)
O1 `time_check` shape (add whatever M1's rule records: per-device `time_delta_ticks` stays; `retried` reasons), O2 `set_by`, O3 refusal texts (add the M1/M2 void and diagnostic reasons), O4 the healthy-cost sentence. Item 6 and the `BOUND` question are separate.

---- plan-dispositions-2.md

# 8b-3 test plan v2 — dispositions of the one re-check (recheck-terra.md, recheck-opus.md; orchestrator 2026-12-01)

The plan's one re-check (AGENTS §9 step 3). All findings adopted; they bind v3 and phase B. No further plan re-check: what remains is settled by failing-first tests and the sub-step reviews. Decided by the orchestrator.

## The rule: a far preset at the start of every attempt (closes Terra M1/M2 partial, Terra new major 1, Opus N1, and simplifies N2)

Value 0 alone is ambiguous on every device, device 0 included: an earlier attempt's pending zero arm can fire at the next attempt's first edge (`p0 = 0`, the set edge reads 0 → 0, invisible), and a follower's stale `last_pps = 0` / old count from an earlier reset cannot be told from this attempt's reset by value. Settled:

1. **Each attempt begins with `set_time_now(F)` on every device, in list order** (an immediate set, no PPS). On the X300 a new control write replaces a pending arm (`timekeeper_legacy.v:22-62`, plan §2, VERIFIED in RTL; that the X300 image instantiates it is INFERRED), so a stale arm from an earlier attempt is cancelled; and every later latch of a device whose arm does not apply is `≥ F`, never 0, and its `time_now` is `≥ F`. `F` is far beyond `NEW_TIME_MAX + BOUND` (e.g. 1000 s, as `sync_check`'s nonce, `sync_check.c:86-89`; pick and justify the value, see the fake below).
2. Then the attempt as v2 says: wait for device 0's latch to change after the preset (its first edge reads `F + x`, never 0 — so `p0 ≠ 0` always); arm 0 on every device; **straddle check first** (device 0's latch changed while arming → void); wait for device 0's latch to change from `p0`; it must read exactly 0 (the set edge) — a change to a non-zero value means device 0's arm did not apply (fail, with the reason); the `(lo, hi]` window and the reads as v2.
3. **Drop the arms deadline** (Opus N2: it only relabels a failure as a void and caused N1's first sequence; with the preset a late arm of a voided attempt is cancelled by the next preset). R9 asserts the straddle reason.
4. Per-device reset evidence stays v2's (`time_now` in device 0's bracket within `BOUND`, every latch `== 0`); with the preset it is now unambiguous: an un-applied device reads `≥ F`. The follower `[0, NEW_TIME_MAX)` window may go if it duplicates device 0's window plus `BOUND` (Opus minor) — keep one statement of the rule.
5. The follower latch diagnostic: after the preset any edge changes a follower's latch to a value `≠ pre`, so "unchanged" now does mean "no edge seen" (Terra minor); keep the diagnostic only for the reason text, and a later read failure must not overwrite an earlier, more specific reason.

**The setter**: replace the leaf trait's `set_time_zero(at_next_pps: bool)` by `set_time_now(ticks)` **in 3a** (the `true` branch is what 8b-3 removes anyway — this moves 3d's leftover rewrite of the forwarding doubles into 3a and gives the preset its call). N = 1 with `time_source internal` calls `set_time_now(0)`. UR-2's method list changes accordingly.

**The fake and `F`**: a preset to `F` makes the fake's count jump; count-keyed faults (`Lost(at)`, `StepBack(at)`, `Unlocked(at)`, `SlowTimeRead(at)`, `TimeReadFailsFor`, …) could become due during the procedure in tests that use an external time source. Audit every existing test that builds an Authority with `time_source != internal` and a count-keyed fault; list them; resolve by evidence (the fault is due only after the Authority is built, or the test keys it differently) — never by weakening a fault's meaning. Report the list.

## Other findings
- **Opus M5 (partial)**: a Run refused before the UHD `prepare` (Validate, Plan, input/link setup, an earlier fragment's failed `prepare`) never reaches `cleanup`, so rendering there leaves `time_check: null`, which UR-30 defines as "no check made" — false. The record must reach the Manifest's `device` row whenever it was made, independent of how far the Run got. Find the path (`ending.rs:265-270`, `pipeline.rs:622`, where `instance.sections` is filled) and add a Validate-refusal test beside C7. If no Module-only path exists, say so with `path:line` and stop for an orchestrator decision before touching the Kernel.
- **M6 (partial)**: R17 and R4 get a `poll_budget` like R1, so a mutant that does not count voids fails by assertion, not by the harness timeout.
- **Terra M3 (partial)**: UR-7e must not claim every lagging follower is refused: a follower lagging device 0 by less than the arm's delivery time takes the next edge with it and passes. State it as part of the limit; R18/V13 pin both sides as far as the fake can.
- **Hardware root-age oracle (Terra new 3, Opus minor)**: D1/D2 bound the root's age from an instant the test records (before `DeviceAuthority::new` returns or the verification end it can read), not a fixed `< 1 s`.
- **Minors**: `PpsOffset` signed, no underflow at `k = 0` or the initial instant; the window boundary — one rule ("ends at or before `lo + 950 ms`" or "before"), spec, code and V7/V7c agree; the healthy-cost sentence is an ideal polling estimate (device-call time and Authority setup excluded), say so; `time_check.last_pps` and `set_value` are always 0 — drop them from O1's proposal or say why they stay; UR-7d's reason strings as a list (rules.py); R14 restated under the preset rule (its expected texts follow from it), and every mutation row's killer re-checked under the new rule.

## Owner items (unchanged; O1 revised per the minor above)

---- dispositions-3a.md

# 8b-3a — dispositions of the sub-step review (review-3a-terra.md, review-3a-opus.md; orchestrator 2026-12-01)

All adopted. Decided by the orchestrator.

1. **`PpsOffset` near the clock origin** (Terra major, Opus minor 1): the `.max(0)` clamp in `pps_index` merges the pre-first-edge state with edge 0, so a +5 ms fake armed at 1 ms applies at 1.005 s and its latch misses the 5 ms edge. Fix so no clamp is needed (normalise the offset into [0, 1 s) or keep a distinct pre-first-edge state); A6 asserts the latch and the arm across the first offset edge from a fresh clock; one row whose killer is that assertion.
2. **`set_time_zero(true)` on a `NoPps` fake** (Terra major, Opus minor 3): until 3c removes the branch, the fake must refuse it as UHD does (`set_time_unknown_pps` throws "Board 0 may not be getting a PPS signal!", `multi_usrp_rfnoc.cpp:912-919`); a test and a row. With `PpsOffset`, the branch waits to the offset edge if that is a small change; otherwise UR-33 states the limit for that call. UR-33 must be true for every call in the interim.
3. **UR-33 wording** (Terra minor, Opus note): the "latch at the host's whole second" / "arm at the next whole second" sentences are the fault-free case; qualify them. `latched_at`'s doc likewise.
4. **`ArmLate` doc** (Opus minor 2): say it is stricter than the X300 (there a late arm comes with a late return after the 1.0 s ack timeout, `x300_fw_ctrl.cpp` `__poke32`).
5. **A6 misses the offset in `fold_at`'s arm check** (Opus minor 4): add the assertion (a second arm inside the offset window after the first arm's edge, on the −5 ms fake) and the row.
6. **Two counters of `set_time_next_pps` calls** (Opus minor 5): `arm_calls` and the `LostOnCall` counter — keep one if they count the same thing; otherwise say in a comment why both.
7. **`on_clock` ignores `config.clock`** (Opus note): assert or document.

For 3c (recorded now, applied there): with no PPS a real X300 keeps a stale latch, not 0 (INFERRED) — the reason text must not say "stayed 0"; `LostOnCall("time_now", n)` also counts `uhd-clock`'s reads, so an integration test naming it with n > 0 depends on timing.

Re-check: Terra alone (small fix).

## Re-check (Terra, recheck-3a-terra.md)
Items 1, 3–7 closed. Item 2 partly: the fake's successful `set_time_zero(true)` returns at the first edge while UHD 4.10 (`multi_usrp_rfnoc.cpp:839-855`) arms the following edge and then waits 1 s, so the fake returns about a second early. Not fixed (orchestrator): the branch is pre-existing (main has the same instant) and is removed by 3c's first change (the setter becomes `set_time_now(ticks)`); no existing assertion depends on the earlier instant beyond the new test, which 3c removes with the branch.

---- dispositions-3b.md

# 8b-3b — dispositions of the sub-step review (review-3b-terra.md, review-3b-opus.md; orchestrator 2026-12-01)

No majors. Minors adopted; minor-only fixes take no re-review (AGENTS §9).
1. Changes row for 3b (UR-6, UR-7) (Terra, Opus 1).
2. UR-7 states the interim: a list of more than one device sets every device's sources and is then refused at the time setting (UR-2's solo routing) until the procedure lands (Terra 1, Opus 4). 3b does not land alone (the step lands whole).
3. UR-7's two `*Test:*` lines: merge into one if it fits `rules.py`'s line limit; otherwise keep two and say why in the report (Opus 2).
4. B1's "no time call" comment claims more than it observes: either make it observe (e.g. device 1 succeeds and the time call order is asserted) or narrow the comment (Opus 3).
5. Notes: the length text's "1 devices" (pluralise or rephrase); the `two_spies` doc comment; `tests/common/mod.rs:525` duplicates the PLL classification — reuse the Authority's (or a shared const) if cheap, else leave a one-line comment naming the Authority as the source of truth. `OneDevice::new` argument order and the doubled device index: no change.

---- dispositions-3c.md

# 8b-3c — dispositions of the sub-step review (review-3c-terra.md, review-3c-opus.md; orchestrator 2026-12-01)

All adopted. Decided by the orchestrator.

## Majors (Terra)
1. **A reversed bracket passes** (`set_time.rs:144` rejects only `tb − ta > BOUND`): `tb < ta` (device 0 stepped back between its two reads) must be re-read (as a crossed bracket), never judged. A V-test on both sides and a rig sequence with a device-0 step-back between the reads; a row.
2. **A stale `time_check` survives on a reused `Bundle`** (`authority.rs:380`, `bundle.rs:97`): every Authority construction replaces the record — cleared at its start, written only on a passing procedure, cleared on an immediate set and on every failure path. A test: external-PPS Authority, drop, internal Authority on the same `Bundle`, a radio built after it renders `null`; a row.

## Minors
- Terra: N8B3C-9's killer tests `first_edge_ok` but not its use — add a procedure-level case (first latch below the preset → the attempt fails/retries as v3 says) and make it the row's killer.
- Spec leftovers (Terra, Opus 1, 7): every current rule that names `set_time_zero` (design/18 :143, UR-33 incl. :497, §6) names the replacement; test names, comments and row names that still say `set_time_zero` are renamed where they describe the new behaviour (update the spec's test lists and row filters with them); `fake_set_time_zero_cancels_a_pending_arm` merged into the `set_time_now` test if it overlaps. Historical Changes rows stay.
- Opus 2: a test for `set_time_now` holding the control mutex through the error-text read and classifying IO/USB/OS errors as a loss (the FFI rig, as for `time_last_pps`), or narrow design/18:139/149 to what is tested.
- Opus 3: cite the five uncited tests (R2, R3, C3 and the others) in their rules' `*Test:*` lines.
- Opus 4: the immediate-set failure text `UR-7: device 0: <e>` (`authority.rs:383`) stated in UR-7 and pinned by a test.
- Opus 5: retarget phase7 U07 so it mutates the order "procedure after `set_sources`" (and rename it), or add a row that does.
- Opus 6: rows for the reason naming the device, the 1100 ms edge-wait limit and the 10 ms settle, or a one-line reason in the report why each is not worth a row; say why the plan's C3/C8 rows were dropped.
- Opus 8: Python — the `next_pps` docstring and the fixture's old `set_by`.
- Opus 9: the reopen test (`protocol.rs:1760`) must tell the replacement's record from the first open's (e.g. a fault that makes the first open's procedure record attempts = 2 before its lock failure, or assert a value only the replacement can have); fix the comment otherwise.
- Opus correction: the X300 instantiates `lib/rfnoc/utils/timekeeper.v` (`fpga/usrp3/top/x300/bus_int.v:541-559`), not `timekeeper_legacy.v`; correct every citation (code comments, spec, Changes row; the plan file is a record, leave it) — the three facts hold there (VERIFIED at source level).

Re-check: Terra alone (the two majors' fixes are small).

## Re-check (Terra, recheck-3c-terra.md)
Major 1 closed. Major 2 partly: an existing radio's `render_time_check()` kept an earlier `next_pps` row on `None` — fixed (it writes the current record, `null` included; test in fake.rs; row N8B3C-48 killed). UR-33's last `set_time_zero` reference renamed. C3/C8 rows not written: one shared `epoch` function and one `Bundle` per open leave no distinct mutant (implementer's reason, accepted). Minor-only after this: no further re-check.

---- dispositions-3d.md

# 8b-3d — dispositions of the sub-step review (review-3d-terra.md; orchestrator 2026-12-02)

All adopted.
1. **An unjudgeable run is not a FAIL** (major): the hardware verdict is `INCONCLUSIVE` when no attempt made a valid comparison (every attempt void: wide/crossed/reversed brackets, late reads, a wide set-edge bracket, a straddle), `FAIL` only when an attempt demonstrated a mismatch (or no PPS edge). The information must come from the procedure, not from parsing the user-facing text: e.g. the procedure's error carries a structured outcome per attempt to the crate's callers (the user-visible refusal text stays exactly as now — if you find no way without changing it, stop and report). Rehearse through `run` with delayed calls (all-void → INCONCLUSIVE; one mismatch among voids → FAIL); rows.
2. **The fresh comparison's FAIL boundary through `run`** (major): a follower that diverges after the Authority is built (a fake knob or fault applied after construction — e.g. a step of the follower's count) → `FAIL` beyond the bound, `PASS` inside it, both through the hardware helper; rows killed by these.
3. **No-transmit check** (minor): judge from every stream the `Bundle` tracks (no fixed 0–7 range), and also count transmit opens over the helper's life on the fakes (an open-and-closed stream must not escape); or narrow the claim to what is checked.
4. **D2's idle source** (note): the bench snippet makes the source's state explicit before D2 (its `ref_locked`/sources printed by the test or a `sync_check probe` line first) so a missing source signal is told from a procedure failure.
Re-check: Terra alone.

## Re-check (Terra, recheck-3d-terra.md)
3 closed. 1 and 2 partly: the remaining gaps are tests only (a mismatch-then-voids run and the tick-adjacent fresh-comparison boundary through `run_with`); both are covered at procedure / pure-judge level (`set_time.rs` OR accumulation, D3) — accepted as minor (orchestrator), Sol's code review may reopen. 4: the orchestrator rewrote the snippet's D2 precondition: a `sync_check separate` (S3) PASS on the same cabling right before D2, which proves the follower sees the source's 10 MHz and PPS edges; a D2 failure counts only after it.

---- dispositions-sol.md

# 8b-3 — dispositions of Sol's code review (sol-code.md; orchestrator 2026-12-02)

All adopted. Decided by the orchestrator. Re-check: Opus + Terra (a hardware verdict and the procedure's timing).

## Majors
1. **The edge-wait deadline uses when the loop woke, not what the reads observed** (`set_time.rs:199`). Settle with the read bracket, as the set-edge wait already does: "no edge by the deadline" is judged only from a read that *began* at or after the deadline and still saw the old latch, with no observation gap wider than the bracket bound before it; an observation gap (host stall, a slow UHD read — two register transactions, each with a 1 s reply timeout, `x300_fw_ctrl.cpp:60-76`) that hides whether the edge came in time makes the attempt **void**, not a demonstrated missing PPS; a change whose observation bracket lies wholly after the deadline is late (void or fail — pick one, state it, and keep UR-7d's reasons and the hardware verdict's judged/unjudged split consistent with it). Tests through the procedure on both sides of the deadline (a stalled poll that resumes after a timely edge → not "no PPS"; a timely no-edge proven by a read after the deadline → refused/judged; a change seen only after the deadline). Rows.
2. **D1/D2 pass after the counts are stepped off the epoch** (`tests/common/set_time.rs:80, 175`): the fresh check compares each device's fresh count with host time elapsed since the successful set edge's bracket (the procedure's `(lo, hi]` — expose what the helper needs), within the bound plus the bracket width; add the equal-step rehearsal (both devices set to 500 ms in `after_new` → FAIL) beside the follower-only one; rows.
3. **D1 can certify one motherboard as a pair** (`hardware.rs:4309`, `bundle.rs:56`; UHD's device cache `device.cpp:212-240`): D1 requires two distinct motherboard serials before the procedure (INCONCLUSIVE "the two args name one device" otherwise), prints both serials with the verdict; rehearsal with two fakes of one serial; row. (The `from_binding` duplicate-serial refusal is 8b-4's.)

## Minors
- UR-7e: describe the limit as the distance *outside the read bracket* (a lead larger than BOUND can pass when the reads are slow); a rehearsal with non-zero read latency pinning that. The trait doc of `time_now` after a non-zero preset; the Python `next_pps` docstring (a daisy-chain leader on its internal reference). Move UR-7d's runtime estimate to the decision record (`plan/phase8b/01-device-bundle.md` gets it at landing — put the text in your report; do not edit plan/phase8b).
- The fake's preset: one effective instant for `fold()` and `zero` (as the arm path does, `device.rs:1794`); a test if a deterministic one exists on the manual clock, else say why.
- Time-check metadata: remove the hardware helper's reconstruction from the error prefix + the separate Bundle flag — carry the outcome with the Authority construction (e.g. the Bundle keeps one record of the last construction's outcome: passed with its check / refused judged / refused unjudged / at once, written once per construction, which `render_time_check` and the helper both read). Keep the radio-first refresh (the server calls it; pinned by its tests) unless your change makes it unnecessary. Share the duplicated shared-clock/Bundle rig setup between the unit and rehearsal rigs where one helper fits both; the rehearsal may hold `Driver` directly.

## Re-check (recheck-sol-terra.md, recheck-sol-opus.md; orchestrator 2026-12-02)
- M3 closed (both). M1 closed (Opus) / partly (Terra): Terra's remaining sequence — a change seen in a narrow bracket that crosses the deadline is accepted — is **not adopted**: the edge is still judged by the latch values and the time_now bracket (every latch must read 0 at that edge), so a late edge cannot certify unsynchronised devices; it only lets a wait end up to ~100 ms after its deadline (recorded; UR-7e's incoherent-PPS limit already covers a PPS that is not one per second). Slow reads lengthen a refusal (about 4 s per wait with 1 s reads, ~12 s for three attempts): recorded, no change.
- M2 closed for Sol's sequence; the residual (Terra major, Opus minor) **adopted**: the hardware verdict is INCONCLUSIVE when a fresh read's bracket or the set-edge bracket it uses is wider than BOUND (10 ms), so a slow read cannot widen the allowed range; rehearse both sides (a 1 s fresh read with stepped counts → INCONCLUSIVE; prompt reads → FAIL as now); rows.
- Opus minors: (1) if a small fake knob can sample the latch at the start of a stall and return at its end, add the early-sample/late-return test and rows for `before >= deadline` → `after >= deadline` and for moving the deadline test above the change test; otherwise list both mutants as not covered, with the reason; (2) the Bundle's unset-state doc mentions "the procedure passed but the Authority then failed"; (3) a rehearsal and a row for a failed serial read → INCONCLUSIVE; (4) UR-7e states the lead that can pass is at most about 20 ms (BOUND plus the read bracket) — check the number against the code; (5) the runtime estimate goes into the decision record at landing (orchestrator).
Re-check of this round: Terra alone.
Final re-check (recheck-final-terra.md): closed; the slow-fresh-read rehearsal uses a 5 ms read with a 4 ms cap instead of a 1 s read with the real cap (the fake cannot make a 1 s read cheaply; same path) — accepted. A healthy pair could be INCONCLUSIVE on every run only under sustained >10 ms scheduling or mutex delays (INFERRED); the bench counts INCONCLUSIVE separately and repeats it.

---- owner decisions (2026-12-02, each asked one at a time)

1. Item 6 (an increment check at connect): **not now** (「はい，okです」). The increments are exact in the distributor topology (60/60, 2026-12-02 E-1) but up to 20 ticks off in the daisy chain (4/20, 2026-11-30): no width refuses a mis-locked follower without risking a healthy bundle on today's data. The limit (a follower locked to another 10 MHz is not caught) goes into 8b-4's KL text (F1).
2. `BOUND` stays 10 ms (「推奨でokです」), after the question when it is checked: once, at connect, at the end of the procedure; the Run's 500 ms check reads each device's lock and time but does not compare devices. Tightening needs the bracket width and the distance split into two values and the bracket width measured first.
3. `time_check` per device row: `{ method: "next_pps", attempts, retried, time_delta_ticks }`, `null` when the time was set at once (「ok」).
4. `set_by`: `ezsdr.radio.uhd.set_time_next_pps:<args>`, the elements `;`-joined for N ≥ 2; `set_time_now:<args>` unchanged (「ok」).
5. Refusal texts as implemented (UR-7d's list; the lock failure unchanged up to `(` with `(device <i>: …)`; `UR-7: device <i>: <message>`; the length text) (「ok」).
6. UR-7's "up to 2 s" leaves the spec; the estimate goes to the decision record (「ok」).
