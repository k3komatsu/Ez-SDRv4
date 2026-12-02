# 8b-3 — reviews (Sol plan and code; Opus and Terra sub-step reviews and re-checks), verbatim except local paths

---- sol-plan.md

**Verdict: revise the test plan before implementation.** The proposed change-wait can miss a successful reset, and the 500 ms window can classify a healthy bundle as failed. The bench verified 20 first-attempt passes with a fresh nonzero nonce and 10 refusals with the follower’s PPS disconnected. Those runs used a poll-count limit and did not exercise zero-valued retries or delayed verification. `bench/2026-11-30-8b0/README.md:5`, `plan/phase8/tools/sync_check/sync_check.c:69`

### Major

1. **VERIFIED against the fake, INFERRED on X300 — A successful retry can be invisible.** In R6, device 0 resets at edge 2 and the delayed follower resets at edge 3. Attempt 2 samples the follower’s baseline after edge 3, so `pre[1] = 0`. Both devices correctly reset at edge 4, but the follower still reads `0`. The wait sees its first change at edge 5 and the 500 ms window voids the attempt. R6 and R9 can therefore take three attempts under the proposed rule where their tests demand two. A healthy first attempt can hit the same problem when the follower’s post-arm baseline read lands just after the target edge. Require unambiguous per-device evidence of the reset, and keep both sequences as tests. `test-plan.md:69`, `crates/ezsdr-radio-uhd/src/device.rs:1256`, [UHD timekeeper logic]​(https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/timing/timekeeper_legacy.v#L76-L85)

2. **INFERRED — The 500 ms window can admit a read of the following edge.** Let the second wait see zero at physical edge `E + 790 ms` after a host stall. Pause another 250 ms before verification. The bracket is narrow, ends only 250 ms after `t_edge`, and reads the nonzero latch from `E + 1 s`. The plan reports a failed arm even though every device reset at `E`. UHD Ethernet control reads can themselves wait a second per try. Bound the possible edge time using the polling observations, and test a delayed latch observation and a call that returns after its deadline. Document the poll deadlines separately from the time spent inside UHD. `test-plan.md:59`, [UHD Ethernet control reads](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_fw_ctrl.cpp#L131-L158)

3. **INFERRED — The check can accept two independent PPS sources.** Arm both devices after their first edges. Device 0 resets at `E`, the follower on an independent source at `E + 5 ms`. Both latches change to zero and the settled `time_now` reads differ by 5 ms, so the bundle passes. If device 0’s external 10 MHz and PPS come from different oscillators, the same check can also publish `Pps` while later physical edges drift away from the root’s whole seconds. State the wiring and coherence preconditions explicitly in UR-7/UR-7a and test the phase-shifted case. The accepted design already identifies this detection limit, and the increment check is outside 8b-3. `plan/phase8b/01-device-bundle.md:136`, `design/01-time-model.md:134`

4. **VERIFIED — The manual-clock rig gives two correct implementations a failing oracle.** `manual()` starts advancing before `drive()` registers, so constructing the clock and then driving it does not establish host time zero. Absolute assertions such as `2.010 s`, and pre-reset latch values measured from fake creation, can differ. Use the existing absolute `sleep_to` pattern and calculate elapsed time from the recorded start. Separately, R12’s follower has run for only about 10 ms when `time_now` is first called after the reset. Its count-keyed `TimeReadFailsFor(1.5 s, …)` never fires there, so a healthy construction returns `Ok`. Inject the failure on the verification call and assert that the call was reached. `crates/ezsdr-radio-uhd/src/host.rs:264`, `crates/ezsdr-radio-uhd/src/device.rs:4821`, `crates/ezsdr-radio-uhd/src/device.rs:1600`, `test-plan.md:151`

5. **VERIFIED — A completed time check can disappear from the Manifest.** Build an external-PPS Authority successfully, then refuse the Run in `prepare` before `self.prepared` is assigned. The proposed `write_sections` hook is skipped because `cleanup` returns early, and the Manifest retains `time_check: null`. Materialize the shared record before that early return and test a failed-Prepare Manifest as well as a clean finish. Extend the existing server reopen test to run external PPS on the replacement handle and check that its finished Manifest carries both the reopen reason and the replacement’s time check. `crates/ezsdr-radio-uhd/src/provider/mod.rs:863`, `crates/ezsdr-kernel/src/coordinator/ending.rs:50`, `crates/ezsdr-server/tests/protocol.rs:1753`

6. **VERIFIED — Several named mutation killers can pass on wrong code.** A4 uses a zero-valued arm against a zero latch and never observes pending state directly. R8 *does* kill removal of the follower wait by checking the error text, but the mutant still refuses because the follower’s `time_now` is about 2.01 s. R9 observes one void followed by success, so a loop that tracks the attempt number but does not charge voids against the limit can pass. V3 cannot distinguish comparing followers with zero from comparing them with `a` after the rule has established `a == 0`. Use a distinct arm value in A4, pin all-void exhaustion with an exact arm count, and drop the equivalent V3 mutation. Give R15 a finite poll-call budget that fails by assertion. Its proposed watchdog lives in the integration harness, while R15 selects a unit test. `test-plan.md:95`, `test-plan.md:190`, `crates/ezsdr-radio-uhd/tests/common/watchdog.rs:83`

### Minor and notes

- **VERIFIED — Hardware oracles.** D1’s root bound can accept a root up to two seconds old on a normal first attempt, and D3 omits D1’s fresh follower comparison. Rehearse the actual verdict on both sides of that comparison and give D2’s informational edge reads a finite exit if PPS disappears. R10 exercises a wide bracket, so keep its name and claims specific to width and add an actual crossed-edge sequence. `test-plan.md:196`, `test-plan.md:148`
- **VERIFIED — Spec and staging.** Break UR-7a into short normative rules with exact test names. Its 1–2 s claim excludes the mandatory 10 ms settle. UR-2 groups `stream_device` with error-stamping methods even though it returns `Option`. Update EA-16’s single-device explanation and remove UR-33’s leftover `set_time_zero(true)` test note. Retarget N8B2A-22 in 3a if `ArmLate` changes the anchored edge expression, and retire N8B3C-20 in 3d when its `true` branch disappears. Check smallest unique token anchors against each sub-step’s actual diff. `test-plan.md:231`, `design/16-easy-api.md:110`, `plan/maintenance/tools/mutations.json:32152`
- **Note — Maintainability and evidence.** Keep one canonical time-check record and render it into the Manifest. Share the per-device routing between singleton trait calls and indexed `Bundle` calls. UHD’s host-side arm writes and the legacy FPGA latch logic were verified from source. The bench image’s use of that RTL and the Module’s zero-valued hardware path remain unverified. `crates/ezsdr-radio-uhd/src/bundle.rs:197`, [UHD X300 arm writes](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L102-L117)

The checkout remains clean at `61fb96c6`.
---- recheck-terra.md

**Verdict: revise v2 before implementation.** The original follower retry case is addressed, but the same zero-latch ambiguity remains on device 0. The plan also has an acceptance hole in the reset evidence and two test-plan failures that can prevent the proposed tests from doing their jobs.

My independent scenarios covered: arms crossing an edge; a stale zero latch; a stall obscuring an edge; missing or offset follower PPS; loss after partial arming; and a retry observing an earlier attempt’s reset.

## Sol M1–M6

- **M1 — partly closed.** R6 removes the follower change-wait and pins the original retry at exactly two attempts. However, device 0 still waits for a *change* to identify the set edge. **Sequence:** an earlier void attempt leaves a pending zero arm; the next attempt’s first observed edge applies it, so `p0 = 0`; the new arm also applies zero at the following edge. The latch stays zero and the successful edge is invisible. The wait can report no edge or observe the subsequent edge and reject its nonzero latch. **VERIFIED** against the fake’s latch semantics; **INFERRED** on X300. `test-plan.md:83`, `crates/ezsdr-radio-uhd/src/device.rs:1256`, [UHD RTL](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/timing/timekeeper_legacy.v#L76-L85).

- **M2 — partly closed.** The `(lo, hi]` bracket and deadline address the reported delayed-observation case **provided the observed change identifies the set edge**. The M1 sequence breaks that premise; the resulting window describes a later edge. The strict “before” wording also conflicts with the boundary tests, which accept exactly 950 ms. `test-plan.md:73`, `test-plan.md:149`.

- **M3 — partly closed.** The wiring preconditions and leading-offset limit are stated and tested. But UR-7e still claims *every* lagging follower is refused. **Sequence:** a follower lags device 0 by 1 ms; its arm reaches it 2 ms after device 0’s edge, after the follower’s edge; both take the next respective edge and their times differ by only 1 ms. The bundle passes despite the stated refusal. **INFERRED** from next-edge arming; the plan itself acknowledges this race. `test-plan.md:279`, `test-plan.md:374`.

- **M4 — closed.** The rig records and aligns to `S`; the verification-call faults are injected and observed directly. `test-plan.md:109`, `test-plan.md:174`.

- **M5 — closed.** Rendering before cleanup’s early return is covered by failed-prepare, clean-finish, and replacement-Bundle Manifest tests. `test-plan.md:104`, `test-plan.md:192`.

- **M6 — partly closed.** A4’s distinct arm and the dropped equivalent mutation are fixed; R1’s poll budget catches a spin on its fake. **Sequence:** mutate void accounting so voids do not consume attempts; R17’s slow reads keep producing voids; the procedure repeats indefinitely. R17 has no poll budget, so its claimed mutation killer can time out as infrastructure error instead of asserting a failure. **VERIFIED** from the proposed rig and budget placement. `test-plan.md:178`, `test-plan.md:182`.

## New majors

1. **`time_now` does not prove the current arm took effect.** A follower can have `last_pps = 0` from an earlier reset, then lose PPS. **Sequence:** attempt 1 resets the follower at an edge but is voided by a late verification read; before attempt 2, follower PPS disappears; at attempt 2’s check, the follower’s old count happens to be close to device 0’s new count—for example, device 0’s set edge is one second after the follower’s last reset, but a sufficiently slow follower clock or a separate counter adjustment has brought the counts within 10 ms. Its stale latch and current time satisfy the judge, so a device without the current PPS can pass. The plan’s assertion that an unapplied arm is *always* at least one second away assumes clock behavior that the check is supposed to validate. **INFERRED**; the bench’s negative control used a follower change-wait and did not test this rule. `test-plan.md:64`, `test-plan.md:55`, `plan/phase8/tools/sync_check/sync_check.c:122`.

2. **R9 contradicts the procedure’s void precedence.** **Sequence:** `slow_next_arm(1 s)` makes the last arm end after `lo0 + 950 ms`; step 2 says to void immediately for late arms, before the straddle re-read. R9 instead requires the exact straddle reason. A correct implementation of the stated order fails R9. **VERIFIED.** `test-plan.md:84`, `test-plan.md:171`.

3. **The hardware root-age oracle can reject a healthy device.** **Sequence:** verification finishes just before its 950 ms deadline; Authority registration, its anchor read, thread startup, or the test’s subsequent root read takes more than the remaining 50 ms. The correct root is now at least one second old and D1/D2 fail. The deadline bounds the verification reads, not the later test observation. **INFERRED** from the sequence; the existing Authority performs additional work after the device read. `test-plan.md:206`, `crates/ezsdr-radio-uhd/src/authority.rs:363`.

## Minors

- `PpsOffset` needs an explicit signed floor and edge representation when `(at − offset)` is negative; host time is a `Duration`, so unsigned subtraction at the initial instant can underflow. `test-plan.md:105`.
- The 950 ms wording says “before,” while V7/V7c accept equality. Pick one rule and make the spec, implementation and tests agree. `test-plan.md:75`.
- The healthy-duration sentence omits time spent in device calls and subsequent Authority setup; present 1.01–2.01 s as an ideal polling estimate, not an unconditional bound. `test-plan.md:88`.
- A later read failure can replace an earlier useful diagnosis with “no PPS edge” merely because the latch equals `pre`; equality alone does not establish that no edge occurred. `test-plan.md:66`.

No files were edited and no builds were run.
---- recheck-opus.md

# 8b-3 test plan v2 — re-check (Opus, read only, 2026-12-01)

Checkout `~/local_work/Ez-SDRv4-8b3` at `61fb96c6`; nothing edited, nothing built. The fake's PPS model was traced by hand (`device.rs:1256-1292` `count_at` / `latched_at` / `fold_at`, `:1627-1640` `set_time_next_pps`) against the v2 procedure (§3.2, §3.3) on the §5 rig (driven manual clock, fakes built at whole second `S`, edges at `S+k`).

## 0. My own failure scenarios (written before reading sol-plan / dispositions / v2)

1. An arm that does nothing, and a device whose count is near 0 or a whole second, passes "a is 0 or k·mcr".
2. With the same value on every attempt, a latch that already reads that value makes an edge invisible to a "latch changed" wait (a retry after a late arm). This applies to **every** handle that is waited on by change, device 0 included.
3. A host stall between seeing an edge and reading: the reads judge the following edge's latch.
4. Arms that straddle an edge (device 0 before it, a follower after it): the devices reset one second apart.
5. Voids not charged against the limit: an endless loop on a sick link (and a test that hangs instead of failing).
6. A spinning edge wait on a driven manual clock: the clock freezes, so the wait never times out.
7. A completed record that never reaches the Manifest because the code path that writes it does not run for every Run ending.
8. A fake fault on the wrong axis (latch vs arm vs count) so that the rehearsal passes where hardware would not.
9. A follower on an independent PPS within the bound passes (detection limit).
10. A failed or lost call retried; a lost call that marks one leaf only.

Scenarios 2 (on device 0) and 7 (Runs that end before the UHD `prepare` is called) turned out to be open in v2. See N1 and M5 below.

## 1. Sol's majors

| # | Verdict | Why |
|---|---|---|
| M1 | **closed** | The follower change-wait is gone (P3). Each follower's reset evidence is now its `time_now` inside device 0's bracket, plus its latch being 0 (§3.1, UR-7c). Traced on the fake: R6 (`ArmLate(1)` on device 1) has `pre[1] = 0` at attempt 2 (`fold_at` folds the attempt-1 arm at `S+3`) and passes on attempt 2 with `time_now = 10 ms`. Attempt 1's reason is `last_pps 400000000`, exactly as R6 asserts. R9 and the "baseline read just after the edge" case no longer depend on a follower change. No sequence makes a non-reset follower pass: its count would have to sit within 10 ms of device 0's, and edges are 1 s apart. The only exception is the stated M3 limit. **But M1's mechanism survives on device 0's own set-edge wait: see N1.** |
| M2 | **closed** | The edge is placed in `(lo, hi]`, where `lo` is the *start* of the last poll that saw the old value (§3.2). A stall inside one poll or between polls therefore widens `hi − lo`, and anything over 100 ms voids. Reads must end before `lo + 950 ms`, and the next edge comes after `lo + 1 s`, so a judged round lies inside the set second. The margin also covers a follower that leads by ≤ `BOUND`: its next edge is after `lo + 990 ms`. Rig numbers check out: R16 gives `lo = S+1.989`, `hi = S+2.190`, so 201 ms. R10c ends its reads at `S+3.060` with `lo = S+1.999`, so 1061 ms. §3.4 lists the UHD call time separately. A read after the next edge is also no longer a wrong *pass*, because v2 demands `a == 0` rather than k·mcr. |
| M3 | **closed (as a stated limit)** | UR-7e states the preconditions. It also states what is not seen: a leading follower within 10 ms, a 10 MHz not coherent with the PPS, and different references. A6, R18a, R18b and V13 pin both sides. Traced: R18a has fake 1's edge at `S+1.995`, takes the arm there, and gives delta `1 000 000` ✓. R18b gives `2 000 001` ticks ✓. The KL text is deferred to 8b-4 (stated). |
| M4 | **closed** | Each rig aligns to `S` with `sleep_to` after `drive()` (`device.rs:4821`). The fakes are built after the alignment, so every instant is computed from `S`. The test thread is the clock's only participant, so the clock is frozen outside the procedure's sleeps. `new`'s `recv_timeout` for the first anchor (`authority.rs:466`) does not let the clock run, so `clock.now() == S+2.010` after `new` is exact. R11 and R12 now inject on the verification call itself and assert that the call was reached. |
| M5 | **partly** | Rendering at the top of `cleanup` covers a Run refused at `prepare`. It does **not** cover a Run that ends before the UHD fragment's `prepare` is called. See the sequence below. |
| M6 | **partly** | A4 (a distinct value plus the pending state read directly), the V3 drop and R1's `poll_budget` are fine. **The void-charging mutant still hangs R17 instead of failing it**, and R9's expected reason contradicts §3.3's order. See below and N2. |

**M5 residual (major; VERIFIED in code).**
- The UHD Provider's `cleanup` runs only for a fragment that is both routed and in `shared.prepared`: `routed()` checks both, `crates/ezsdr-kernel/src/coordinator/ending.rs:265-270`, and is used by RestoreBaseline at `:334-335`.
- A fragment enters `prepared` just before its own `prepare` call (`pipeline.rs:622`).
- `run_cleanup` (`crates/ezsdr-kernel/src/run.rs:553-574`) iterates only `reverse_order`, which comes from `routing()` (`ending.rs:32`). Routing is set at `pipeline.rs:315`.
- So every Run that ends before the UHD fragment's `prepare` is *called* never reaches `cleanup`. That covers:
  - Validate refusals (`pipeline.rs:285-287`, KC-7; `:290-293`, KC-8);
  - Plan refusals both before routing (`:302-312`) and after it (`:316-323`: KC-2, the device-paced refusal), because routed is not enough;
  - `check_inputs` / `create_links` / `create_collector` failures (`:328-329`);
  - an earlier fragment's failed `prepare`.
- `assemble_manifest` still reads every Provider slot's `instance.sections` (`ending.rs:53-73`). A failed Run reaches it through `fail` → `ending::request` → `settle` → `cleanup` (`pipeline.rs:935-937`, `ending.rs:16-46`).
- Sequence: connect with `time_source = external`, so the procedure passes and the Bundle holds the record. Then submit a Spec refused at Validate (KC-7, e.g. a rate outside the envelope).
- Observable: the finished Manifest's `device[0].time_check` is `null`. UR-30's draft defines `null` as "the time was set at once", which is false for this Run.
- C7 is not affected: there the UHD `prepare` was called, so the fragment is in `prepared`.
- The trait has no `&mut` hook before `prepare` (`module_api.rs:1083-1099`: `instance` and `coerce` take `&self`), so moving the render earlier inside the Provider does not work.
- Options: write the record into `instance.sections` when it is made, or have the row hold a shared handle to the Bundle's record that `instance()` reads.
- Test: C7's twin with a Validate refusal (KC-7).

**M6 residual (major for the gate; the hang is INFERRED, because the mutant's code shape is not written yet).**
- R17 (`test-plan.md:178`) is the only rig killer named for N8B3C-15, "a void not charged against the 3" (`test-plan.md:198`, "N8B3C-15 … → R17, R9").
- Under that mutant every attempt of R17 is void (`slow_every_read(950 ms)`), so the loop never ends and the test runs to the harness timeout. Only R1 has a `poll_budget` (`test-plan.md:163`, §5.4 note at `:182`).
- At the gate a timeout is `ERROR`, not `killed` (AGENTS §7, note 51 stage M), and the row does not declare `"kill": "bound"`.
- R9 (`:171`) kills the mutant only if it also stops incrementing `attempts`, which depends on the mutant's shape.
- R4 (`:166`, no PPS at device 0) has the same exposure for a mutant that does not charge a no-edge failure.
- Fix: give R17 and R4 a `poll_budget` sized to 3 attempts plus a margin (e.g. 3 × 2 300 polls; with N1's fix add one second of polls per attempt). The mutant then panics on its 4th attempt.

## 2. New majors in v2

**N1 — device 0's set-edge wait is a "latch changed" wait, and `p0` can already be 0. Any attempt that ends while device 0's arm is still pending makes the next attempt's set edge invisible. (VERIFIED on the fake model, `device.rs:1256-1292, 1627-1640`, against `test-plan.md:83-85`. INFERRED on hardware: it rests on the plan's §2 reading of `timekeeper_legacy.v` that the latch at the arm's edge is the armed value, and on §3.7 step 5 / `x300_fw_ctrl.cpp`, where one control resend makes an arm call take 1 s or more.)**

No device fault is needed. v2's own arms-deadline void produces it.

- **Sequence A (the R5 rig, fake 1 `slow_next_arm(960 ms)`):**
  - Attempt 1: device 0 is armed at `S+1.000` for edge `S+2`. Fake 1's arm ends at `S+1.960`, which is 961 ms after `lo0 = S+0.999`, so the attempt is void. Device 0's arm is still pending.
  - Attempt 2: the first-edge wait (from `S+1.960`, baseline `mcr`) sees the latch go `mcr → 0` at `S+2`, because device 0's pending arm fires there. So `p0 = 0`. The new arms target `S+3`, where the latch goes 0 → 0. The set-edge wait times out at `S+3.100` with `no PPS edge on device 0 within 1100 ms`, a false reason.
  - Attempt 3 passes (`p0 = mcr` at `S+4`).
  - Two such slow arms in three attempts give a refusal with `no PPS edge on device 0 within 1100 ms` while PPS is present.
- **The same happens after a straddle void** in which device 0's arm was issued before the edge and a follower's after it (device 0's arm fires at the next attempt's first edge).
  - R9 escapes only because its void is detected at `S+2.000`, after device 0's arm already fired. That makes the next baseline 0 and the next first edge `mcr`.
  - R10c, R16 and R17 void after the set edge, so nothing is pending.
- **Sequence B (a late arm on device 0, N = 1, R14 rig with `ArmLate(2)`):**
  - Attempt 1: `a = 400000000`, fail (correct).
  - Attempt 2: the first edge `S+3` reads 0 (the late arm lands), so `p0 = 0`. The arm is late again, the set edge `S+4` reads `mcr`, and the attempt fails (correct).
  - Attempt 3: the first edge `S+5` reads 0 again, so `p0 = 0`. This arm is on time, and device 0 **is** reset correctly at `S+6`, but 0 → 0 is no change. The run is refused with `no PPS edge on device 0 within 1100 ms`.
  - With `ArmLate(1)`, the run passes only on attempt 3, and `retried` holds the false reason.
- **Observable:** a physically correct attempt is refused or wasted. The reason sends the user to a PPS cable that is fine. The design's own retry case (a slow control call) triggers it.
- Same mechanism as Sol's M1. v2 removed the change-wait from the followers but kept it on device 0 (`test-plan.md:85`, §3.3 step 3; UR-7b). The pass judgement (`a == 0` plus `time_now`) is sound. Only the *detection* of the set edge breaks.
- **Lean fix** (§3.3 step 1): a first edge whose latch reads `SET_VALUE` is not used; keep polling to the next edge, with the deadline restarting there. Then `p0 ≠ 0` always and the set edge always changes the latch.
- **Tests:** sequence A passes on attempt 2 with `retried == ["the arms ended 961 ms after the first edge's bracket began (950 ms allowed)"]`. N = 1 `ArmLate(1)` on device 0 passes on attempt 2 with `retried == ["device 0: last_pps 400000000 is not the set time 0"]`. A mutation row removes the skip.
- **What the fix changes elsewhere — the plan must restate R14 (`test-plan.md:176`).** Re-traced with the skip:
  - Attempt 1 reads `400000000` at `S+2`.
  - Attempt 2 skips `S+3` (0), takes `S+4`, and arms late to `S+6`. Its set edge `S+5` reads `400000000`, with `time_now ≈ 2.01 s`.
  - Attempt 3 is the same: it skips `S+6`, takes `S+7`, and reads `400000000` at `S+8`.
  - R14's expected text therefore becomes `…: device 0: last_pps 400000000 is not the set time 0`. Its point, "the §3.7 rule 'a multiple of `mcr`' would pass attempt 2", disappears, and the window refuses anyway.
  - N8B3C-10 (`a != 0` → `a % mcr != 0`) is then killed only by V2 at the pure level. A whole-`mcr` latch with `time_now` inside `[0, 1.1 s)` on device 0 requires `p0 = 0`, which the skip excludes, so the mutant is near-equivalent at rig level. Say so in the plan rather than keep R14's claim.
- The per-attempt wait and §3.4's refusal bound grow by up to 1 s per skipped edge (an attempt's first-edge wait can take up to 2.1 s).
- N2's "keep the arms deadline with a rig test" option below (sequence A) passes on attempt 2 only with this fix. Without it, it takes 3 attempts.

**N2 — R9 fails on code that follows §3.3's order. (VERIFIED from the plan text.)**
- §3.3 step 2 (`test-plan.md:84`) checks "arms ended after `lo0 + 950 ms` → void" **before** the straddle re-read. UR-7a (`test-plan.md:263-265`) lists them the other way round ("a value other than `p0`, or an arm that ends later than 950 ms"), so the plan contradicts itself.
- R9 (`test-plan.md:171`): `slow_next_arm(1 s)` on fake 1 makes the arms end at `S+2.000`. With `lo0 = S+0.999`, that is 1001 ms, so §3.3 voids the attempt with `the arms ended 1001 ms after the first edge's bracket began (950 ms allowed)`. R9 asserts `retried == ["an edge passed while the arms were issued"]`.
- Any edge that passes during the arms comes after `lo0 + 1 s`, so it trips the arms deadline too. In a rig, the straddle reason is reachable only when the straddle check runs first.
- Related:
  - If phase B reorders to fix R9, the arms-deadline call site is killed only by the pure V7c (`test-plan.md:151`, `arms_late` called directly). N8B3C-8d at the call site then survives.
  - On the fakes the arms deadline never changes an outcome. Every case it voids is either refused by the judgement anyway (a leading follower whose arm lands a second late fails `last_pps == 0`) or is a correct pass (arms end in `(lo0 + 950 ms, E + 1 s)` with no edge passed). It only relabels a fail as a void, and it is N1's trigger.
- Recommend: run the straddle check first. Then either drop the arms deadline (lean: one constant, one rule clause, one row and one test fewer, and N1's sequence A disappears, though N1 still needs its fix for the straddle and late-arm cases), or keep it with sequence A as its rig test (which needs N1's fix).

## 3. Minors

- **D1's `0 ≤ now(root) < 1 s`.** The rule bounds the reads' end at `lo + 950 ms`, not `new`'s return or the test's own read afterwards. A correct pass whose `a` read is slow (900+ ms, so `tb − ta` stays small) can put the test's `now(root)` at or past 1 s. This is unlikely on hardware. Bound it by the record instead (e.g. from the reads' end), or allow `< 1 s + ε` with ε stated.
- **`time_check.last_pps` and `set_value` are always 0** whenever the row exists, so they are constant fields (O1). Worth saying to the owner. `time_delta_ticks`, `attempts` and `retried` carry the information.
- **UR-7c's follower window `[0, 1.1 s)`** is implied by `ta`, `tb` in `[0, 1.1 s)` plus `BOUND`, up to 10 ms at the top. It is harmless but is a second copy of the window. V6's follower row is its only killer.
- **The diagnostic `no PPS edge by the check`** relies on `pre[i]` being read before the follower's set edge. The bracket void makes the contrary unreachable except for a leading follower beyond `BOUND`. Fine, but UR-7c could say the diagnostic only names the reason.
- **A6**: with `PpsOffset(+5 ms)` the latch also changes at `S+0.005`, not only `S+1.005`. Pick sample instants that do not straddle it. With a negative offset, `k·1 s + offset` for `k = 0` underflows a `Duration`. Construct at `S ≥ 1` (the rig does) or saturate.
- **UR-7d's reason list** is one long sentence of ten strings. It may trip `rules.py`'s line or marker checks, so consider a list.
- **The arms deadline in UR-7a and §3.3** (see N2): if it stays, give both the same order.
- **C4/C6/C7/C8 and C5 run on non-driven threads.** Under host load they may take attempt 2 (a bracket void). v2 already avoids asserting `attempts == 1`. Keep it that way for C5's reason text too: C5 asserts the no-PPS text, and a void can never replace that reason, because a no-PPS device 0 never gets past step 1. OK.

## 4. Summary

M1, M2, M3 and M4 are closed; M5 and M6 are partly closed. There are two new majors:
- **N1**: device 0's set edge is invisible whenever an earlier attempt ended with device 0's arm still pending, because `p0` is then 0. This happens after an arms-deadline void, a straddle void or a late device-0 arm. A correct attempt is then wasted or refused as `no PPS edge on device 0`. The fix rewrites R14's expectation.
- **N2**: R9's expected reason contradicts §3.3's check order, and the arms deadline is behaviourally redundant.

The residuals of M5 and M6 and N1/N2 are plan edits: about two rules, R14 restated and four tests. None reopens the design.

Not done: no builds were run, and the UHD / `timekeeper_legacy.v` source was not re-fetched. N1's hardware side rests on the plan's §2 reading of that source and on §3.7 step 5.

---- review-3a-terra.md

**Review: two majors and one minor.** The offset boundary and the active external-time path can both make the fake give a misleading result for PPS behavior.

- **Major — The first positive-offset edge can be skipped.** **VERIFIED from code.** Create a fake on a fresh manual clock before 5 ms, with `PpsOffset(+5 ms)`, then arm it before 5 ms. The next edge should be at host time 5 ms, but `crates/ezsdr-radio-uhd/src/device.rs:1041` clamps both the pre-edge index −1 and edge index 0 to 0. The arm is therefore scheduled for 1.005 s, and the latch also misses the 5 ms edge (`crates/ezsdr-radio-uhd/src/device.rs:1774`, `crates/ezsdr-radio-uhd/src/device.rs:1357`). A test of synchronization near clock origin can consequently observe the wrong edge. A6 starts at `S ≥ 1 s`; its origin check only calls the methods and does not assert the first edge’s behavior (`crates/ezsdr-radio-uhd/src/device.rs:5350`). Preserve a distinct pre-first-edge state and assert the latch and arm across 5 ms.

- **Major — `NoPps` is bypassed by the currently active external-time path.** **VERIFIED from code; X300 outcome INFERRED from UHD.** Construct an Authority with external time and a `NoPps` fake. `crates/ezsdr-radio-uhd/src/authority.rs:362` still calls `set_time_zero(true)`, and `crates/ezsdr-radio-uhd/src/device.rs:1647` waits for a device-count boundary, resets time, and returns success without checking for PPS. The corresponding UHD unknown-PPS operation detects a PPS transition and fails when none arrives, as described by [UHD’s PPS input example](https://github.com/EttusResearch/uhd/blob/master/host/examples/test_pps_input.cpp). This can let an external-time test pass on a missing PPS until 3c replaces the path. The brief explicitly defers the setter replacement to 3c, so the interim behavior needs coverage or an explicit restriction.

- **Minor — UR-33 contradicts its new fault rules.** **VERIFIED.** `design/18-uhd-radio.md:438` still says the latch is always at the host’s whole second and every arm applies at the next whole second, then says `PpsOffset`, `ArmLate`, and `NoPps` change those behaviors. Qualify the original statements as the fault-free case.

The brief’s deferral of the setter change explains its absence from this diff. I found no additional concrete routing, loss-marking, shared-clock deadlock, or retargeted-mutation finding in the review. I did not run builds or mutations. The requested `gh api` calls could not connect; I inspected the [UHD 4.10 FPGA source](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/timing/timekeeper_legacy.v) and [X300 controller source](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp) through the web instead.
---- review-3a-opus.md

# 8b-3a sub-step review (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b3`, uncommitted diff = `diff-3a.patch` (checked identical). No build, no mutation run. `rules.py --base 61fb96c6`: 0 problems (run read-only).

**Verdict: no major. 5 minors, 5 notes.**

## 1. My own failure scenarios (written before reading the plan)

From the purpose and code, with the UHD v4.10.0.0 sources read:

- S1 **Arm edge latch at its own edge.** In `timekeeper_legacy.v`, on an armed PPS edge `vita_time_lastpps <= time_at_next_event`, else `vita_time + INCREMENT`; `armed` is set by any ctrl write and cleared by the event. So the latch at the arm's own edge is the armed value, a later ctrl write (set-now) cancels a pending arm, and a second arm replaces the first. The fake does all three. **VERIFIED, no finding** (A6 `behind` latch `== ticks(30)` at its edge matches the RTL).
- S2 **No PPS.** `x300_timekeeper::set_ticks_next_pps` is three pokes (`x300_mb_controller.cpp:121-128`), and `mb_controller::timekeeper::set_time_next_pps` only converts (`mb_controller.cpp:225-228`). `set_time_source` has no PPS check (`x300_mb_controller.cpp:187-193`, a TODO). So "arm answers success, nothing applies" is right. **VERIFIED.** But `set_time_unknown_pps` throws "Board 0 may not be getting a PPS signal!" after 1100 ms (`multi_usrp_rfnoc.cpp:909-921`), and the fake's `set_time_zero(true)` ignores `NoPps` (m3).
- S3 **Late arm.** `x300_ctrl_iface::poke32` waits 1.0 s for the ack and tries 3 times (`x300_fw_ctrl.cpp` `__poke32`, `recv(..., 1.0)`). A ctrl write that lands an edge late therefore comes with a call that returns ≥ 1 s late. `ArmLate` returns at once and applies late, which no X300 can do. That makes the fake stricter than the hardware, which is allowed, but its doc states the wrong mechanism (m2).
- S4 **Offset arithmetic at the origin.** With `pps_index(...).max(0)`, a positive offset near the clock origin misses edge 0 (m1).
- S5 **Routing.** Checked: `_of(i)` reaches `leaves[i]`, the stamp uses the same `i`, a loss marks every device once, and `only()` gives 0 or refuses. No wrong-device or lost-marking path found.
- S6 **Shared manual clock.** Every new knob sleeps before taking `st` (`device.rs` time_now, time_last_pps, set_time_next_pps), and `timed_out` sleeps outside the lock. `poll_budget` panics while holding only its own std mutex (later accessors use `into_inner`). No deadlock or wrong advance found.
- S7 **Fold under offset.** A mutation-coverage gap (m4).
- S8 **Retargets.** Each retargeted row still mutates the behaviour it was written for (the arm edge `+1` dropped, the edge from the device count, `only` → `Ok(0)`, the `[i]` count write, the range checks with `pps_instant`). OK.

## 2. Findings

### Minor

**m1. A positive `PpsOffset` near the clock origin misses edge 0, and an arm made before it applies one edge late.** VERIFIED by code reading.
- Code: `pps_index` (`device.rs:1041`, `(at − offset).div_euclid(1 s).max(0)`) and the constructor's `pps_edge: pps_index(pps_offset(&config), zero)`.
- Sequence: `let d = manual(FakeConfig { faults: vec![PpsOffset(5_000_000)], .. })` gives zero ≈ µs, so `pps_edge = 0`. Then `d.set_time_next_pps(T)` at host 1 ms gives `edge = 0 + 1`, which is host 1.005 s.
- Wrong outcome: at host 0.5 s, `time_now()` is still the old count, not `T + 0.495 s`, and `time_last_pps()` is 0, not the count at 5 ms. This contradicts UR-33's new sentence ("puts the device's PPS edges that many nanoseconds after the host clock's whole seconds").
- The clamp sits on the index, not the instant, so the doc ("an edge instant before the clock's origin is clamped") describes the wrong thing.
- Not reachable by the planned rig tests (S ≥ 1 s; R18c's +0.5 ms is built on the rig). A6's `fresh` loop asserts only that nothing panics, so it passes on this.
- Fix (smallest): normalise `r = offset.rem_euclid(1 s)` and use `k = ⌊(at − r)/1 s⌋ + 1`, `instant(k) = (k−1)·1 s + r`. Every edge is then ≥ 0 with no clamp. Alternatively, use a signed index. Make A6's origin check assert a value: a +5 ms fake on a fresh clock latches at 5 ms.

**m2. The `ArmLate` doc claims a hardware mechanism the fault does not model** (`device.rs` `FakeFault::ArmLate`, and A5's comment).
- On the X300, a resent ctrl poke returns only after its ack (1.0 s a try, `x300_fw_ctrl.cpp __poke32`), so a late arm is always visible as a late return. In the procedure (3c) the straddle check then voids it.
- `ArmLate` gives an on-time return with a late application. That is stricter than the X300 (fine under §3), but it is not "a control call whose request was resent".
- Why it matters: R6/R7/R14/R19's `last_pps … is not the set time` reasons would be read as the hardware's late-arm signature. On the bench the same fault shows as a straddle void.
- Fix: reword to "an arm that applies one edge late although its call returned before the edge, stricter than the X300 (whose acknowledged poke returns only after the write); it stands for an ignored or delayed arm the host cannot see".

**m3. `set_time_zero(true)` on a `NoPps` or `PpsOffset` fake still zeroes at the count's next whole second.**
- Code: `device.rs:1647-1654`, unchanged.
- The X300 path, `uhd_usrp_set_time_unknown_pps`, throws "Board 0 may not be getting a PPS signal!" after 1100 ms with no PPS (`multi_usrp_rfnoc.cpp:912-919`, VERIFIED).
- Sequence: a `NoPps` fake, then `DeviceAuthority::new(Bundle::one(fake), …, "external", "external", …)` (`authority.rs:362` calls `set_time_zero(true)`). The fake answers `Ok` and the epoch is registered. The X300 refuses.
- The new UR-33 sentences ("`NoPps` … applies no arm"; `PpsOffset` "for the latch, the arm and the count's changes alike") are false for this call until 3c deletes the `true` branch.
- No 3a or 3b test combines these. The orchestrator has settled that the branch goes in 3c's first change, so this is a tracking item: confirm 3c removes the fake's `true` branch (and its `sleep_ticks(wait)`). If 3c slips, have the fake's `true` branch honour `NoPps` with UHD's text.

**m4. A6 does not cover the plan's "offset ignored by `fold_at`" for the arm filter.**
- A6 does kill a mutant of `fold_at`'s `pps_edge` update (`max(self.pps_index(at))` → `at.as_secs()`): `behind`'s latch at S+1.006 stays `ticks/200`.
- It does not kill `st.pps_arm.filter(|arm| self.pps_index(at) >= arm.edge)` → `at.as_secs() >= arm.edge`, because no count change happens inside an offset window after an arm's edge.
- Counterexample on that mutant: an `ahead` (−5 ms) fake armed with 30 s at S+1.000 (edge at S+1.995). A second arm at S+1.997 skips the fold, and the new arm replaces the applied one. `time_now()` at S+1.998 is the old base count, not 30 s + 3 ms.
- Add one assertion to A6 (a second arm at S+1.997 on `ahead`) and a row.

**m5. Two counters of one thing.**
- `Fake::arm_calls` (new) and `named_calls["set_time_next_pps"]` (incremented by `lost_at` in the same call) both count `set_time_next_pps` calls.
- They differ only on a call whose `fold_at` fails (`arm_calls` is bumped after it). Nothing documents or tests that difference.
- Use the `named_calls` ordinal (taken in `lost_at`), or state why a failed call must not consume an `ArmLate` ordinal.

### Notes

- n1. `latched_at`'s doc (`device.rs:1356`) still says "the last whole host second". With `PpsOffset`, it is the device's last PPS edge.
- n2. `on_clock` ignores `config.clock`, so a fake built with the default config (`ClockMode::Real`) on a manual host carries a config that contradicts its clock. No code reads `config.clock` after construction (grep: only `device.rs:1104`), so it is harmless today. The doc states it.
- n3. `Bundle::*_of(i)` panics on `i >= len()`, as `ref_locked_of` already did. A panic on a Provider thread is a lost device (UR-16), and the spec is silent. The callers will iterate `0..len()`. Acceptable; say so in UR-2 or leave it.
- n4. For 3c: the fake's `NoPps` latch is its creation 0, but a real X300's `vita_time_lastpps` is reset only with the FPGA (RTL `reset`) and keeps an earlier session's value. Set-now does not touch it (RTL). 3c's diagnostic text "its last_pps stayed 0" is fake-specific; on the bench it prints whatever value is stale. INFERRED (that the timekeeper is not reset at session open).
- n5. `LostOnCall("time_now", n)` now counts every `time_now`, including the Authority clock thread's polls (`authority.rs:103`). An integration test that names `time_now` with `n > 0` while an Authority runs would depend on poll timing. A7 uses a bare fake, so this is fine now; avoid it in 3c and 3d.

## 3. Against the plan (v3 §5.1, dispositions) and the brief

- Scope matches the brief: the setter (`set_time_now`), A2's `set_time_now` row, A9–A11 and plan rows N8B3A-12…15 move to 3c by the orchestrator's decision. No `set_time_zero`, `hardware.rs` or measurement edits.
- A1, A3–A8 are present and assert what the plan says. In A1, routing for all four methods is checked on index 1 and only `time_now_of` on index 0; stamping is checked on both indices. Acceptable.
- Rows: renumbered against the plan (the plan's -4 `on_clock` is now -5, plus `len` -4, three `LostOnCall` rows and the knob row -15). Each named killer kills its mutant on my reading.
  - N8B3A-5's anchor (`host, #[cfg(test)] eob_error…`) is unique and does mutate `on_clock`'s clock.
  - N8B3A-11 swaps the sign in the index only. A6 kills it.
  - Gap: m4. The plan's A6 also lists "fold_at", which has no row.
- Retargets: N8B2A-3/-4/-22, the `only` refusal row, the raise-priority row, N8B2A-37, the counts row and N8B2D-1/-3/-4 are re-anchored on the new text with the same mutated behaviour. N8B2A-18 stays (its retirement goes with the setter to 3c).
- Spec: UR-2's closing sentences follow plan §7 minus `set_time_now_of`. `stream_device` is separated as the minor asked. UR-33's sentences, the *Test:* lists and the Changes row are fine. The text this change makes false: m3 (until 3c), m1 (the first-edge case) and n1 (code doc).
- Maintainability:
  - One routing helper (`only` + `_of`) as asked. `solo` is removed with no leftover.
  - `pps_index`/`pps_instant` exist as both free functions and method wrappers. They are thin, and the free functions are needed by the constructor. Note only.
  - `pps_offset` rescans `config.faults` on every call. Storing the offset once in `Fake` would remove the scan and is optional.
  - m5.

---- recheck-3a-terra.md

**Items 1 and 3–7 are closed; item 2 is partly closed.** The `NoPps` refusal is fixed, but the successful `set_time_zero(true)` path does not reproduce UHD’s sequence.

1. **Closed — first offset edge.** A fake armed before its first edge now applies the arm at that edge. The normalized index distinguishes “before first edge” (`0`) from edge `1`; the new test asserts both latch and arm behavior. `crates/ezsdr-radio-uhd/src/device.rs:1036`

2. **Partly closed — unknown PPS.** `NoPps` now waits 1100 ms, refuses, and leaves the count running. Offsets also move the successful path’s wait. **Remaining sequence, VERIFIED:** call `set_time_zero(true)` before an incoming edge. The fake resets and returns at that first edge, with the latch folded before the reset; UHD observes a transition, arms the reset for the **following** edge, then waits one second. Thus the fake returns about a second early and can report a different last-PPS latch. The new test explicitly requires the fake’s earlier instant. See `crates/ezsdr-radio-uhd/src/device.rs:1650`, `crates/ezsdr-radio-uhd/src/device.rs:5400`, and [UHD 4.10 source](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/multi_usrp_rfnoc.cpp#L839-L855). The existing external-source integration test checks call order, not the reset instant. I found no existing assertion requiring the earlier instant beyond the new test. `crates/ezsdr-radio-uhd/tests/fake.rs:462`

3. **Closed — wording.** UR-33 qualifies the original PPS rules as fault-free; `latched_at` describes the device edge. `design/18-uhd-radio.md:440`

4. **Closed — `ArmLate` description.** It now identifies the on-time return with late application as stricter than the X300. UHD’s acknowledged control writes retry on communication failure. `crates/ezsdr-radio-uhd/src/device.rs:352`, [X300 control source](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_fw_ctrl.cpp#L38-L52)

5. **Closed — offset-aware fold.** The second arm at 1.997 s checks that the first arm, applied at 1.995 s, remains reflected in the count. `crates/ezsdr-radio-uhd/src/device.rs:5367`

6. **Closed — duplicate counters.** `ArmLate` uses the `named_calls` ordinal; a call reaching `lost_at` consumes it even if folding subsequently fails. This is a fake fault’s call-counting convention, not an X300 hardware ordinal. Calls rejected earlier as unreachable do not reach the counter; that fault remains active, so I found no subsequent successful arm whose timing this changes. `crates/ezsdr-radio-uhd/src/device.rs:1770`

7. **Closed — clock mode.** `on_clock` stores the supplied host’s mode, and the test checks the formerly contradictory manual-host/default-config case. `crates/ezsdr-radio-uhd/src/device.rs:1114`

For the neighboring arithmetic, **VERIFIED by code reading**: offsets normalize into `[0, 1 s)`; `+5 ms` first edges occur at 5 ms, `−5 ms` at 995 ms, and zero offset has an edge at the origin. Exact edge instants advance the index, so an arm made on one targets the following edge. Whole-second offsets normalize to zero.

Rows **N8B3A-16–22** have named killers that fail their respective mutations on inspection: first-edge state, both offset-blind folds, missing-PPS refusal, offset-blind zero wait, clock-mode normalization, and arm ordinal. This is a static assessment; I did not run mutations or builds. The checkout diff matches `diff-3a-v2.patch`.
---- review-3b-terra.md

**Review: no major implementation findings.** I found two minor spec issues.

- **Minor — UR-7 omits the current two-device refusal. VERIFIED.** `design/18-uhd-radio.md:183` describes configuring the list and then setting time, but a two-device Bundle is deliberately refused at the singular `set_time_zero` call after both source changes (`crates/ezsdr-radio-uhd/src/authority.rs:374`, `crates/ezsdr-radio-uhd/src/bundle.rs:232`). The brief explicitly identifies this intermediate behavior. State the refusal until 3c replaces it; this also makes the partial-switch consequence clear.

- **Minor — the 3b Changes row is missing. VERIFIED.** The plan calls for a dated UR-6/UR-7 row for 3b, but the latest row in `design/18-uhd-radio.md:968` records 3a only.

The source loop stops on the first failure, and the server retains the prefix check and drops the failed radio before reopening. The N=1 epoch calculation is shared by prepare and the Authority. The reviewed mutation rows have assertions that distinguish their stated changes; this is a static assessment, not a mutation run. The empty-list case is refused by the length check because a Bundle cannot be empty, though the new test does not exercise that case explicitly.

No tests or mutations were run; the review was read-only.
---- review-3b-opus.md

# 8b-3b sub-step review (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b3`, uncommitted diff over `dcc25815`. Checked: the diff, `bundle.rs` per-device methods and `only()` routing, `catalogue.rs` reopen loop, every `DeviceAuthority::new` / `epoch` caller, every text consumer of the lock refusal (Rust, Python, KL-1), the changed and new mutation rows in both lists. Ran `rules.py --base 61fb96c6` (0 problems: every anchor unique) and `cargo fmt --all --check` (clean). No build or test run (the implementer and the gate run them; a probe build here would need touching the tree's mtimes).

## Own failure scenarios (written before reading the plan)

| # | Scenario | Result |
|---|---|---|
| S1 | Sources set in reverse order, or device `i` given device 0's element, or a device skipped | Code iterates `devices.iter().enumerate()` and calls `set_sources_of(i, one…)` (`authority.rs:370-372`). B1 pins the cross-leaf order through the shared log; N8B3B-1/-6 kill reverse and device-0-for-all. Skipping a device (e.g. `.skip(1)`, `.take(1)`) would also fail B1(a)'s exact log. OK |
| S2 | Partial failure: device 0 switched to external, device 1 fails; what the server's reopen does | Unreachable in 3b: `one_device` refuses `args.len() > 1` (`devices.rs:89`), the server and `common/mod.rs` build `Bundle::one`. When reachable (8b-4), the server drops the whole Bundle and reopens every device on the `REFERENCE_DID_NOT_LOCK` prefix (`catalogue.rs:159`); `open_with_pll_retries` re-runs `new` on the same Bundle, re-setting device 0 (idempotent). No wrong outcome found |
| S3 | UR-6 prepare check and the Authority disagree on epoch | Both call `epoch()` on the same `one_device` element (`provider/mod.rs:285`, `catalogue.rs:152`). `common/mod.rs:465` passes `authority_args` instead of `args`, as before (unchanged behaviour). At N = 1 `epoch` destructures `devices[0]` exactly as the old three arguments. OK |
| S4 | Refusal text no longer matches a consumer | `REFERENCE_DID_NOT_LOCK` stays at byte 0 (server reopen `catalogue.rs:159`, `common/mod.rs:499`, `multichannel.rs:1153`); text up to `(` unchanged (`protocol.rs:1719`, `fake.rs:4893`, KL-1 `KNOWN_LIMITATIONS.md:18` quotes `(…)`); `protocol.rs:1764` (Manifest `first_error`) is a prefix check. Python: no consumer (`grep -rn "reference clock\|did not lock\|UR-7" python/` finds only docstrings). OK |
| S5 | Length check misses a case | `!=` covers shorter and longer; empty list is refused because `Bundle::new` refuses empty (`bundle.rs:53`), so `epoch(&devices[0])` cannot panic via `new`. B2 covers 1-vs-2, 3-vs-2, 2-vs-1 and checks no leaf call. OK |
| S6 | Tests pass on wrong code | B1(a) "no time call" is vacuous (see minor m3). Otherwise each assertion observes the behaviour it names |
| S7 | Rows whose killer cannot kill | Each N8B3B row traced against B1/B2: -1 (log order), -2 (`(device 1: ` missing), -3 (prefix off byte 0), -4 (`assert_eq` "UR-7: device 1: refused"), -5 (`(device 1: `), -6 (d1 logged with internal), -7 (shorter: `only()` refusal text ≠; longer: index panic), -8 (d0 logged `"internal" "external"`). All killable |
| S8 | Retargeted rows no longer mutate their behaviour | J36/J66 (Provider epoch with internal/external clock), N8B2B-12 (Debug text to opener), N8B2B-13 (sources swapped), R09 (time source internal), U07 (time before sources, `old2` removes the later call) each produce the same program as before. J35/J63/J67 anchors in `epoch`'s body are unchanged and still compile (`&String == &str`). The phase7 row `if false && e.message.contains("Reference Clock PLL…")` now lands in `sources_error`, same behaviour. OK |

Plan comparison (§5.2, §6.5, §9.2): all B1–B4 tests present; plan rows N8B3B-1…5 all present (renumbered: plan -4 = impl -7, plan -5 = impl -6) plus three extra (-4 other-error naming, -5 index 0 for all, -8 `OneDevice::internal`). §9.2 caller table fully applied. §6.5 re-anchors J36/J66/N8B2B-13 done; J44, also named in §6.5, anchors on the prepare comparison `if epoch.as_ref() != Some(&self.epoch) {` (`mutations.json:598-602`), not on the `epoch(…)` call, so it needed no re-anchor (the plan's listing is slightly over-inclusive).

## Majors

None.

## Minors

- **m1 — spec Changes row missing.** Plan §7 ("Changes-table rows (one per sub-step, dated when applied): … 3b UR-6, UR-7 (O3)") — `design/18-uhd-radio.md:968` has the 3a row only; no 3b row. `rules.py` does not require it.
- **m2 — two `*Test:*` lines under UR-7.** The diff adds a second `*Test:*` line (`design/18-uhd-radio.md:199`) directly after the existing one (`:198`); the plan §7 text gives one merged list. Rule format (AGENTS §2) is one `*Test:*` line per rule; merge them.
- **m3 — B1(a)'s "no time call" observes nothing.** In `ur_07_sources_are_set_in_list_order_device_0_first` (`authority.rs:~826-832`) device 1's `set_sources` fails, so no time call can follow regardless; and a time call *before* the loop on this two-leaf Bundle is refused by `Bundle::only()` (`bundle.rs:~125`) without touching a leaf, so it is killed by the empty log, not by observing a time call. The comment/assert message ("no time call after") claims more than the rig can see. The behaviour is pinned at N = 1 by U07 → `ur_07_the_time_is_set_at_the_next_pps_with_an_external_source`. Fix: reword the comment (or leave the real check to 3c's R5, which logs per-leaf time calls).
- **m4 — UR-7 text over a two-device list.** The spec now says `new` takes a list of any Bundle length and sets every device's sources, "then sets the time of the one device"; a valid two-device list actually sets both devices' sources (up to 30 s each on the X300) and then fails with `UR-7: UR-2: set_time_zero on a Bundle of 2 devices needs a device to ask` (`authority.rs:373` → `bundle.rs:232`). Unreachable through the server/`one_device` in 3b and replaced in 3c; acceptable as an intermediate state, but worth one clause ("a list of two or more is refused when the time is set, until …") or an explicit note in the 3b record that 3c must not land separately.

## Notes

- n1 — Duplicated PLL classification: `tests/common/mod.rs:525` (`set_sources_with_pll_retries_every`) says it formats "as `DeviceAuthority::new` does", but now produces `REFERENCE_DID_NOT_LOCK (<text>)` while `sources_error` produces `… to its <src> source … (device <i>: <text>)`. Only the prefix is keyed, so nothing breaks; pre-existing duplication, slightly widened. For 8b-4 (per-device raw `set_sources_of`) consider exporting `sources_error`.
- n2 — Device index in two places: `set_sources_of` stamps `DeviceError::device = Some(i)` (`bundle.rs:105`), and `sources_error` takes the loop's `i` separately. They agree by construction; using `e.device` would leave one source of truth. Not required.
- n3 — `"… holds 1 devices"` (B2's pinned text) — grammar; unreachable from a user in 3b.
- n4 — `two_spies` doc says the log is "cleared after the Bundle is built", but the helper does not clear it; callers do, and the clear is redundant anyway since `share_log` is installed after `Bundle::new`. Nit.
- n5 — The Manifest's `first_error` and the Connect refusal text gain `device 0: ` (user-visible); this is owner item O3, still open per the brief. The one-place strings are `sources_error` (`authority.rs:352-359`) and the length text (`authority.rs:368`).
- n6 — `OneDevice::new(args, clock_source, time_source)` takes three positional `&str`; a swapped call compiles. Fine for tests (rows N8B2B-13/R09 rely on exactly that), just noting.

---- review-3c-terra.md

**Review: FAIL.** The time-setting sequence largely follows the 3c plan, but the judgment can accept an invalid read bracket, and a reused Bundle can report stale time-setting evidence.

- **Major — a backward step in device 0’s clock can pass an unsynchronized bundle.** **VERIFIED in the judgment; INFERRED as a hardware fault scenario.** In `crates/ezsdr-radio-uhd/src/set_time.rs:144`, the width check rejects only `tb - ta > BOUND`; it does not reject `tb < ta`. For example, with both latches zero, device 0 reads `ta = 200 ms`, then steps backward to `tb = 10 ms`, while a follower reads `200 ms`. The negative width passes, and the follower’s distance is computed as zero. The procedure can therefore return success even though device 0 finishes roughly 190 ms behind the follower. Reject or reread a reversed bracket, and pin the sequence with a test.

- **Major — a previous PPS record survives a later immediate set on the same Bundle.** **VERIFIED by control flow.** Construct an Authority with an external time source, drop it, then construct one with an internal time source on the same Bundle. The second construction sets time immediately, but `crates/ezsdr-radio-uhd/src/authority.rs:380` never clears the prior record in `crates/ezsdr-radio-uhd/src/bundle.rs:97`. A subsequently constructed radio renders `method: next_pps` although its current Authority used `set_time_now`. Clear or replace the record as part of each construction, including failure paths, and test Bundle reuse.

- **Minor — the first-edge mutation checks the helper but not its use.** `plan/maintenance/tools/mutations.json:35357` mutates `first_edge_ok` and runs its direct unit test. Removing the call at `crates/ezsdr-radio-uhd/src/set_time.rs:233` leaves that killer green. Add a procedure-level case in which the first latch is below the preset and pin the refusal or retry.

- **Minor — the spec retains removed setter names as current behavior.** `design/18-uhd-radio.md:143` still names `set_time_zero` as a control call; UR-33 also uses it for clearing state and still describes `set_time_zero(true)` at line 497. Historical Changes rows and test function names can remain historical, but these current rules should name the replacement behavior.

The server’s reopen path creates a fresh Bundle, and the new tests cover both Authority-first and server radio-first Manifest rendering, including refusal before prepare. The shared epoch function also keeps the current single-device prepare check aligned with the Authority. The Bundle record and rendered Manifest row remain two copies by design, so their lifetime needs the correction above.

The tagged [UHD X300 controller](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp) writes distinct control values for immediate and next-PPS sets. The tagged [FPGA timekeeper](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/timing/timekeeper_legacy.v) supports the modeled replacement of an armed command and latching the armed value at the event; hardware behavior remains subject to the planned bench checks.

This was a read-only review. I did not run tests, builds, or mutations.
---- review-3c-opus.md

# 8b-3c sub-step review (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b3`, branch `work/8b3`, uncommitted diff over 911b0a3e (+ `src/set_time.rs`). Nothing edited, formatted or built. Ran only `rules.py --base 61fb96c6` (0 problems) and `cargo fmt --all --check` (clean).

**Verdict: no major.** 0 major, 9 minor, 9 notes.

## 1. My own failure scenarios

I wrote these from the code and the UHD v4.10.0.0 sources. I read brief-3c and the dispositions' "For 3c" note after the code, and the test plan last. Each line gives the outcome I found.

**UHD source: the X300 runs the RFNoC `timekeeper.v`, not `timekeeper_legacy.v`.**
- VERIFIED: `fpga/usrp3/top/x300/bus_int.v:541-559` instantiates `lib/rfnoc/utils/timekeeper.v`. This matches `x300_timekeeper::set_period` existing in `x300_mb_controller.cpp:130-136`.
- In that module, a write to `CTRL` replaces the mode bits and re-arms (`timekeeper.v:169-172, 285-289`). So `set_time_now` cancels a pending PPS arm: the event fires at once (`:263-279`).
- The latch at an armed edge is the armed value; any other edge latches `time + 1` (`:298-308`).
- `EVENT_LO` is held and committed together with `EVENT_HI` (`:160-167`).
- The last-PPS read is coherent: reading LO shadow-latches HI (`bus_int.v:488-489, 505-506`). `get_ticks_last_pps` reads LO, then HI (`x300_mb_controller.cpp:105-110`). So an edge that lands between the two peeks cannot produce a torn `p0`, a false "below the preset", or a false straddle.
- `multi_usrp_rfnoc::set_time_now` and `set_time_next_pps` loop over the board's timekeepers (`multi_usrp_rfnoc.cpp:892-907`). The X300 has one (`bus_int.v:191`). `mb_controller.cpp:220-228` does a plain `to_ticks`. The preset `(1000, 0.0)` is exact.

**Device calls and PPS edges**
- S1. The preset arrives while an arm from the previous attempt is pending, and an edge falls between `EVENT_HI` and `CTRL`. The pending arm fires with F, then `CTRL` sets F again. That edge is seen before `wait_change(None)` reads the old value. Harmless.
- S2. An edge falls between device 0's preset and the first latch read. `old` is already F+x, and the wait takes one more second. Harmless (`set_time.rs:198-221`).
- S3. Edges during the arms:
  - An edge after device 0's arm, or after any arm, is caught: the straddle re-read follows all arms (`:236-243`).
  - An edge after the last arm but before the re-read makes a healthy attempt void. That costs one retry and the window is about one read. Acceptable.
- S4. A follower with no PPS whose stale latch is 0 (left by an earlier Run's set edge): its `time_now` is at least F, so it fails and is reported as "no PPS edge" (`:147, 158-161`). Refused, correctly.
- S5. A follower whose PPS lags device 0's by more than its arm takes to arrive:
  - It takes the arm one edge early.
  - If the lag is ≤ 10 ms, its latch at the check is 1 s.
  - If the lag is > 10 ms, its latch is 0 but its count is about 1 s ahead.
  - Refused either way.
- S6. A follower whose PPS leads by more than 10 ms is refused on its count.
- S7. Two devices with internal sources (unsynchronised):
  - They pass when their PPS phases happen to fall within the UR-7e window, about 1 % per attempt. The root is then `Pps`.
  - This is documented in UR-7e.
  - It cannot be reached in 8b-3: `one_device` yields one device.
  - 8b-4's `from_binding` must refuse it (plan 01 §3.7, l.137).
- S8. Device 0's latch read stalls on a UHD retry for up to 3 s: the bracket is wider than 100 ms and the attempt is void. The procedure does not spin, because every loop sleeps `POLL` and is bounded by `EDGE_WAIT` (`:209-213`).

**Host stalls**
- S9. Reads end after `lo + 950 ms` and are void (`:140-142`). The next edge is after `lo + 1 s` because the edge is after `lo`: the poll that started at `lo` read the old value. Correct.
- S10. On the manual clock, a busy participant freezes the clock, so a stall costs no clock time. In the rig tests the outcome is exact. In the server and `common::assembly` tests, the threads do not drive the clock, so it runs at real speed: a refusal would take three voids in a row. See N7.

**Faults, retries and losses**
- S11. A call that fails mid-procedure ends it with `UR-7: device i: …`. A loss marks every leaf. Neither is retried (`:225-231, 276-283`).
- S12. A failed attempt leaves an arm pending on a follower. The next preset cancels it (VERIFIED above).

**The server, UR-6 and the Manifest**
- S13. The server's reopen:
  - The UR-7 refusal text does not start with `REFERENCE_DID_NOT_LOCK` (`authority.rs:41`), so the device is not reopened (`catalogue.rs:161`).
  - The reopen builds a new `Bundle`, so a stale record cannot reach the replacement.
  - The first open fails at `set_sources`, before any record exists.
- S14. The UR-6 check at prepare against the Authority's epoch: both sides call `authority::epoch` with the same one-element list (`provider/mod.rs:285`, `catalogue.rs:152`). Consistent.
- S15. A Run refused before `prepare`:
  - The radio-first builder (the server) renders the record after `DeviceAuthority::new` (`catalogue.rs:155`).
  - The Authority-first builder renders it at the end of `from_binding` (`provider/mod.rs:386`).
  - `write_sections` changes row 0 in place (`provider/mod.rs:551`) and does not drop `time_check`.
- S16. An Authority refused by the procedure has no Run and no Manifest. The reason is carried only in the error text. That is acceptable.

## 2. Compared with the plan and the brief

- Every V test (V1–V14), R test (R1–R20; R13 and R15 folded in as the plan says) and C test (C1–C8) exists.
- Constants, reasons, order of checks, the straddle check first, void accounting, the stale-latch wording ("stayed <t>"), and `render_time_check` on both builders all match v3 §3–§4.
- The removal is complete in code: no `set_time_unknown_pps` declaration or call remains in `crates/`. The only hits are a negative assertion in `protocol.rs:1661` and Kernel examples.
- Every N8B3C row names a killer in the right crate and binary (lib, `fake`, `protocol`). I traced N8B3C-3, -10, -23 (spin, caught by `poll_budget`), -26, -30, -31 and -33: each named killer observes the change.

## 3. Findings

### Minor

**m1. Stale spec sentence.**
- Where: `design/18-uhd-radio.md:143` (Threads).
- It still lists `set_time_zero` among the control calls. The method no longer exists.

**m2. `set_time_now`'s error handling is specified but not tested.**
- Where: `design/18-uhd-radio.md:139, 149`.
- The spec now says `set_time_now` holds the control mutex through the error-text read and classes `IO`/`USB`/`OS` as a loss. It cites `ur_03_uhd_pps_calls_report_the_handles_error_text_and_keep_lost` and `uhd_pps_calls_hold_the_control_mutex_through_the_error_read`.
- Both tests exercise only the getter and `set_time_next_pps` (`uhd.rs:2419-2420`, `:2460-2462`).
- Wrong code that would pass: `uhd.rs:872-874` moves `let _control` after the call. No test turns red.
- Fix: add `set_time_now` to both loops; the stub at `uhd.rs:2069` already exists.

**m3. Tests the spec does not cite.**
- Where: `set_time.rs:570` (R2), `:584` (R3), `:324` (V1), `:388` (V8); `tests/fake.rs:371` (C3, `ur_06_the_provider_accepts_its_own_authority_s_root`).
- R3 is the only Authority-level test of "set at once, no record, no PPS call".
- R2 is the only test of the `Arbitrary` epoch through the procedure.
- C3 belongs in UR-6's *Test:* line.

**m4. The set-at-once failure text changed without spec or test.**
- Where: `authority.rs:383`.
- It changed from `UR-7: {e}` to `UR-7: device 0: {e}`.
- No rule states it and no test pins it. Only phase7 U07's `new` text mirrors it.

**m5. Phase 7 row U07 no longer tests ordering.**
- Where: `plan/phase7/tools/mutations.json:505`.
- It now injects an extra `set_time_now(0)` before the sources. It no longer moves the time setting before the sources.
- Its killer catches the extra call through the new "no `set_time_now 0`" assertion. The order "procedure after `set_sources`" (`sources < armed`, `fake.rs:521`) has no row.
- The name ("the device's time zeroed before its sources are set") now describes a different mutant.

**m6. Plan rows with no counterpart.**
- These behaviours are reachable and their killers exist, but no row breaks them:
  - "the reason names device 0 always": `wrong_latch(k + 1, …)` → `wrong_latch(0, …)`, killed by R7 and R8.
  - The `EDGE_WAIT` bound removed (`set_time.rs:211`): R4 would panic at its budget.
  - `SETTLE` removed (`:249`): R1's clock assertion and R18c.
- The plan's C3 row (Provider epoch rule) and C8 row (record from a second copy) were dropped silently. Both are near-impossible with one shared `epoch` and one `Bundle` per open. Record them as dropped, with that reason.

**m7. Leftover names of the removed setter.**
- Tests in `device.rs`:
  - `ur_33_set_time_zero_clears_the_short_guard` (`:4638`).
  - `ur_33_an_orphan_does_not_outlive_its_origin_a_time_zero_or_a_spec_change`, with variant label `"set_time_zero"` (`:4927-4937`).
  - `fake_a_count_change_by_set_time_zero_or_a_step_back_…` (`:5090-5100`).
  - `fake_set_time_zero_cancels_a_pending_arm` (`:5217-5226`); its assertion message says "did not survive set_time_zero".
- Comment at `device.rs:5205`.
- Row names at `plan/maintenance/tools/mutations.json:23011` and `:32153`.
- `fake_set_time_zero_cancels_a_pending_arm` now largely overlaps the new `fake_set_time_now_sets_the_count_cancels_an_arm_…` (`:5379`). Keep one, or rename it to its remaining case (a test's `set_time`).

**m8. Python leftovers.**
- `python/ezsdr/session.py:696-698`: the `next_pps` docstring still states the old rule ("both sources not internal"). EA-16 now adds "several devices set at one PPS edge".
- `python/tests/test_easy_api.py:1528`: the fixture still uses `set_by` `…set_time_unknown_pps:…`.
- Neither changes behaviour.

**m9. The reopen test cannot fail for the reason its comment gives.**
- Where: `crates/ezsdr-server/tests/protocol.rs:1760` (C8, `ea_07_the_reopen_with_an_external_pps_carries_the_replacement_s_time_check`).
- It asserts only `method == "next_pps"`. The first open fails at `set_sources`, before any record exists. So the test cannot tell "the replacement's record" from "the first open's", although its comment claims it does.
- It does pin the reopen together with the record. Either soften the comment, or assert a value the replacement alone produces (for example `attempts`, which this thread cannot pin; probably accept the softer comment).

### Notes

**N1. The plan cites the wrong FPGA module.**
- The plan's §2, the 3a dispositions and §11 Q1 cite `timekeeper_legacy.v` and mark "the X300 instantiates it" INFERRED.
- The X300 instantiates the RFNoC `timekeeper.v` (`bus_int.v:541-559`). Its behaviour on all three facts is the same (citations in §1), and the last-PPS read is coherent.
- Correct the citation in the decision record. The facts become VERIFIED at source level, with only the hardware run still pending.

**N2. `TimeCheck.rereads` is test-only data in a production struct.**
- Where: `set_time.rs:46-47`.
- `rounds` returns `READS` (3) when every round was crossed, although only 2 rounds were re-reads (`:186`; V10 asserts 3). The field's doc says "rounds that were read again". Align the doc or the count.

**N3. The record can go stale on a second `new`.**
- Where: `authority.rs:380-384`.
- The set-at-once branch does not clear the `Bundle`'s record, so a second `new` on the same `Bundle` after a passing procedure would keep a stale record.
- Unreachable today: the server makes one Authority per `Bundle`, and `open_with_pll_retries` (`tests/common/mod.rs:464`) retries only on the lock failure, which comes before the procedure.
- The record kept in the `Bundle` and the rendered row are otherwise one record and one projection, written once. That is acceptable.

**N4. O1: procedure-wide fields repeat in every row.**
- `attempts` and `retried` describe the whole procedure but are repeated in every device row (`set_time.rs:52-54`).
- `time_delta_ticks` drops the sign, so lead and lag cannot be told apart. Worth showing the owner with O1.

**N5. O3: wording for one device.**
- The refusal says "the devices did not take one PPS edge" also for N = 1 (`set_time.rs:66-68`).

**N6. Old spec text that still stands.**
- `design/18-uhd-radio.md:24`: the "Setting device time (VERIFIED, `set_time_unknown_pps`)" bullet and the `design/01` `set_by` examples still name the old call.
- They remain true as UHD facts and examples. Optionally add "(no longer called; UR-7a)".

**N7. Some tests run the procedure on a running clock.**
- The C tests on an undriven manual clock (`fake.rs` C3, C4, C7, C7b; `protocol.rs` C5–C8) and the epoch and order tests on the real clock run the procedure against real time.
- A refusal needs three voids in a row, each caused by a stall over 100 ms at the edge or over 950 ms in the reads. Flakiness under the gate's load is improbable, and C4 already avoids `attempts == 1`. Watch the gate.

**N8. KNOWN_LIMITATIONS.**
- KL-6 still covers N = 1 with external sources.
- UR-7e's "does not see" list (a lead within 10 ms, a PPS not coherent with the 10 MHz, different 10 MHz references) becomes user-visible once N ≥ 2 is reachable (8b-4). It needs a KL entry or a pure refusal there; the owner decides.

**N9. A small diagnostic gap in the judgement.**
- The follower diagnostic (`set_time.rs:147`) can mislabel a follower that had edges as "no PPS edge" in one case: `pre == l` coincides only when a lagging follower's stale latch equals the value at its early edge.
- I found no realistic sequence on the X300 (the latch is `time + 1` at every edge), so I did not count it.

## 4. Maintainability

- One decision point for "procedure or at once": `sets_time_at_an_edge`, used by `new` and `epoch` (`authority.rs:336-353`).
- The judgement is pure and tested as a table. I/O sits in one function.
- No duplicated decision.
- The leftovers are m7 and m8.
- The test helper `refused()` (`set_time.rs:541-543`) is only an alias of `refusal`; trivial.

---- recheck-3c-terra.md

**Re-check: partly closed.** The reversed-bracket fix closes the reported failure. Clearing the Bundle record fixes the reported radio-built-after sequence, but an existing radio can retain the old rendered record.

- **Major 1 — reversed bracket: closed.** `crates/ezsdr-radio-uhd/src/set_time.rs:147` rereads when `tb < ta`. The boundary test accepts `tb == ta` and rejects a one-tick reversal; the rig test exercises a device-0 step. A follower already stepped back when read is rejected if its distance exceeds the bound. A step *after* its read is not observable by this sampling procedure.
- **Major 2 — stale evidence: partly closed. VERIFIED.** Authority construction clears the Bundle record first and writes a new one only after successful construction (`crates/ezsdr-radio-uhd/src/authority.rs:373`). Thus a mid-procedure refusal leaves it empty, and a radio built afterward sees `null`. The server reopen creates a fresh Bundle (`crates/ezsdr-server/src/catalogue.rs:136`). **Remaining sequence:** build a radio after a passing PPS Authority, drop that Authority, construct an immediate-set Authority on the same Bundle, then call `render_time_check()` on the existing radio. The method returns on `None`, leaving its earlier `next_pps` row intact (`crates/ezsdr-radio-uhd/src/provider/mod.rs:393`). The refusal test covers an early list-length refusal, not a mid-procedure refusal after the prior success.

The minor dispositions are:

- **First-edge procedure coverage: closed.** The new rig test checks retry and absence of an arm on the failed attempt; N8B3C-9 now targets it.
- **Removed setter names: partly closed.** Current UR-33 text still says a drain ends at `set_time_zero` (`design/18-uhd-radio.md:475`). The cited tests and other identified current references were updated.
- **Immediate-set FFI locking and errors: closed.** Both FFI test loops now include `set_time_now`.
- **Five missing test citations: closed.**
- **Immediate-set error text: closed.** The rule and a test pin the device index and leaf error.
- **U07 ordering row: closed by inspection.** Its test checks source-setting precedes the preset.
- **Additional mutation rows: partly closed.** Rows 44–46 cover the requested device reason, edge wait and settle. The supplied disposition still requests an explanation for dropping C3/C8; I did not find a separate implementation report recording it. The original review explains the shared `epoch` and one Bundle per open as the reasons.
- **Python docstring and fixture: closed.**
- **Reopen test: closed under the disposition’s comment alternative.** The revised comment acknowledges that it cannot distinguish the two records.
- **FPGA citation correction: closed in the checked code and spec.**

The two new fake knobs default to `None` and zero, respectively; their unset branches leave the existing behavior unchanged (`crates/ezsdr-radio-uhd/src/device.rs:1181`).

For the renamed tests, the five affected rows N67F-17–19 and N8B2A-23–24 retain uniquely matching anchors and point to the renamed killers. The remaining two renamed tests have no matching mutation-row filters. By static inspection, their assertions retain the relevant checks.

N8B3C-37–47 each have a uniquely matching anchor and an apparent killer: respectively reversed-round reread, one-tick boundary, refusal clearing, immediate-set clearing, successful record, procedure first-edge check, first-edge boundary, follower index, polling budget, elapsed settle time, and error text. N8B3C-40’s second anchor also matches once. These are **static assessments**, not observed kills: as requested, I ran no mutations, builds, or tests.
---- review-3d-terra.md

**Review: two major findings.** I would fix these before using the printed verdicts as bench evidence.

1. **Major — A measurement that could not judge synchronization is reported as a hardware failure.** **VERIFIED** from the code; actual X300 call latency is **INFERRED**, not measured in this review. On a healthy pair, suppose the device-0 bracket is wider than 10 ms on all three reads, or the set-edge bracket exceeds 100 ms. The procedure treats that attempt as void, retries, and eventually returns the same refusal prefix used for a confirmed mismatch. The new helper turns every such refusal into `FAIL`. Thus slow Ethernet control or scheduling can produce a bench row claiming failure of the PPS rule when no comparison was valid. See `crates/ezsdr-radio-uhd/src/set_time.rs:142`, `crates/ezsdr-radio-uhd/src/set_time.rs:269`, and `crates/ezsdr-radio-uhd/tests/common/set_time.rs:182`. Preserve the distinction between an unjudgeable attempt and a demonstrated mismatch through the final verdict, and rehearse it with delayed calls.

2. **Major — The fresh-comparison failure boundary is not rehearsed through the hardware helper.** **VERIFIED.** With the follower 10.000005 ms ahead, the Authority itself refuses before `fresh_comparison` runs; the test therefore does not show that a *successful* Authority followed by an out-of-bound fresh comparison yields `FAIL`. The pure D3 test exercises `judge`, but cannot catch a wiring error between the fresh read and the verdict. The 5 ms case and mutations 12–13 prove that a nonzero value is printed, not that a late divergence is rejected. See `crates/ezsdr-radio-uhd/tests/fake.rs:12884` and `crates/ezsdr-radio-uhd/tests/common/set_time.rs:200`. Arrange a follower change **after** Authority construction and pin both sides through `run`.

3. **Minor — The no-transmit assertion checks only stream IDs 0–7.** `Bundle` accepts arbitrary stream IDs, so an open stream 8 is reported as `tx_streams=0`; a stream opened and closed during the helper would also escape this final-state check. The current test path contains no TX operation, but the assertion does not establish the broader claim. See `crates/ezsdr-radio-uhd/tests/common/set_time.rs:160` and `crates/ezsdr-radio-uhd/src/bundle.rs:192`.

4. **Note — D2’s idle source remains a bench assumption.** It is opened but its sources and outputs are not explicitly configured or checked by the test. UHD has separate controls for [reference and PPS outputs](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp); those controls alone do not establish their state for this run. A missing source signal can consequently be confused with a procedure failure. Confirm source configuration and output at the bench; do not treat opening the device as proof.

The age window includes time spent in slow calls, so I did not find a false failure from call latency alone in the upper-bound arithmetic. The 5 ms period margin remains **INFERRED** until measured. I found no TX call in D1/D2 and no swap of the two environment variables in their construction. I did not run tests or mutations; `gh api` was unavailable, so I inspected the UHD v4.10 source via its raw URL.
---- recheck-3d-terra.md

The first major is **partly closed**: the classification logic handles the requested sequences, but the mixed-attempt cases are not all rehearsed through the hardware helper. The fresh-comparison major is also **partly closed** at the requested near-boundary precision. The TX minor is closed; the D2 source note remains open.

1. **Unjudgeable refusal — partly.** All void attempts now yield `INCONCLUSIVE`; any demonstrated mismatch, whether before or after void attempts, makes an exhausted run `FAIL`. The OR accumulation in `crates/ezsdr-radio-uhd/src/set_time.rs:295` supports both orders. The all-void path is rehearsed through `run`, while void-then-mismatch is tested at procedure level. **Remaining test gap:** mismatch then voids, and a mixed run through `run`, are not pinned; a regression in their wiring could still escape.

2. **Fresh comparison — partly.** A post-Authority follower step now reaches the real helper: 9 ms passes and 11 ms fails, with the failure attributed to the fresh comparison (`crates/ezsdr-radio-uhd/tests/fake.rs:12973`). **Remaining test gap:** just inside and just outside 10 ms are tested only in the pure judge, not through `run_with`. Rows 21–22 cover the wide-bound and pure-bound mutations respectively; they do not establish tick-adjacent end-to-end behavior.

3. **TX stream check — closed for the adopted scope.** `open_streams` checks all tracked IDs, and the rehearsal catches stream 9; fake call logs also check for TX calls during the successful helper run (`crates/ezsdr-radio-uhd/tests/fake.rs:12919`). The hardware verdict checks streams still open at the end, as UR-34 now states. An open-and-close on hardware remains outside that final-state check.

4. **D2 source — open.** The snippet asks for confirmation, but its proposed `sync_check probe` reads the source’s own lock and time, not its output signals or selected sources (`plan/phase8/tools/sync_check/sync_check.c:347`). The D2 `describe` line likewise does not explicitly read sources or outputs. **Remaining sequence:** source output is off, probe reports PASS, D2 reports no PPS; the source fault can still be mistaken for a procedure failure. The scope alternative addresses PPS only and needs an explicit appropriate check of the reference and source configuration too.

The Bundle fact starts false, is cleared at the start of every `DeviceAuthority::new`, and is written on exhausted procedure refusal; success and early errors leave it cleared (`crates/ezsdr-radio-uhd/src/authority.rs:373`, `crates/ezsdr-radio-uhd/src/bundle.rs:111`). A later successful Authority therefore clears a prior unjudged refusal, although that exact sequence is not tested. The refusal still uses the unchanged formatter and last-attempt reason. Rows 16–20 target the new classification and reset; retargeted rows 7–13 match the revised paths by inspection.

No new major found. This was read-only; I did not run tests or mutations.
---- sol-code.md

**Fix the edge-wait deadline and the D1/D2 verdict checks before landing 8b-3.** Reviewed `61fb96c6..e4830a8d` on `work/8b3`.

### Major

1. **A healthy PPS can be reported missing, and a late edge can pass the 1100 ms deadline. VERIFIED in code.** Read the old latch at 999 ms, let a healthy PPS arrive at 1000 ms, and resume polling at 1120 ms after a host stall. `wait_change` exits before another read, and the attempt counts as a demonstrated missing PPS. Three such attempts make D1/D2 print `FAIL` on healthy hardware. Conversely, a poll started at 1099 ms can return a new latch sampled after 1100 ms and be accepted. An X300 latch read uses two register transactions, each with a one-second Ethernet reply timeout before retry. Use the observation bracket to distinguish a timely edge, a timely observation of no edge, and an observation gap that makes the attempt void. Exercise both sides of the deadline through the procedure. `crates/ezsdr-radio-uhd/src/set_time.rs:199` · `crates/ezsdr-radio-uhd/tests/common/set_time.rs:190` · [UHD latch read](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L105-L110) · [UHD Ethernet retries](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_fw_ctrl.cpp#L60-L76)

2. **D1/D2 can pass after the clock is stepped off the PPS epoch. VERIFIED by tracing the rehearsal seam.** Let a healthy D1 run finish construction at about 2.01 s. In `after_new`, immediately set both counters to 500 ms. The fresh comparison reads zero skew, 500 ms fits the allowed age window of roughly 10–1015 ms, and the registered epoch stays `Pps`. The helper prints `PASS` even though neither counter now counts from the set edge. Earlier retries and PLL setup widen that window further. Check each fresh count against host time elapsed from the successful set-edge bracket, and add the equal-step case alongside the existing follower-only divergence rehearsal. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:80` · `crates/ezsdr-radio-uhd/tests/common/set_time.rs:175` · `crates/ezsdr-radio-uhd/tests/fake.rs:12973`

3. **D1 can certify one motherboard as a synchronized pair. INFERRED on X300 from the tagged UHD source.** Point both D1 addresses at the same X310 with a working external reference and select `distributor`. UHD can return the same live device from its address cache. `Bundle::new` accepts both handles, so both arms target one counter and the comparison can print `devices=2 … PASS`. Require two distinct motherboard serials and print them with the verdict. `crates/ezsdr-radio-uhd/tests/hardware.rs:4309` · `crates/ezsdr-radio-uhd/src/bundle.rs:56` · [UHD device cache](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/device.cpp#L212-L240)

### Minor

- **UR-7e overstates the physical skew it detects. VERIFIED.** A follower leading by 15 ms can read 29 ms while device 0 brackets it with `[12, 20] ms`. The observed distance is 9 ms, so UR-7c correctly passes the round. Describe the limit as distance outside the read bracket, and exercise it with nonzero read latency. Also update `time_now` to describe the current count after a nonzero preset, and the Python `next_pps` docstring to cover a daisy-chain leader on its internal reference. Move UR-7d’s ideal runtime estimate to the decision record. `crates/ezsdr-radio-uhd/src/set_time.rs:141` · `design/18-uhd-radio.md:218` · `crates/ezsdr-radio-uhd/src/device.rs:182` · `python/ezsdr/session.py:694`
- **The FakeDevice preset can misattribute a PPS latch on the real clock. VERIFIED from the implementation.** If a PPS falls between `fold()` and the second host-clock read that assigns `zero`, a later latch read can give that earlier edge the new 1000 s count. Take one effective instant for both operations, as the arm path already does. `crates/ezsdr-radio-uhd/src/device.rs:1672` · `crates/ezsdr-radio-uhd/src/device.rs:1794`
- **Time-check metadata depends on a caller refresh. VERIFIED.** The server refreshes it in time for a Run refused before `prepare`. Another radio-first builder can assemble the same Bundle and Authority and leave `time_check: null` until it explicitly refreshes the row. The hardware helper also reconstructs a typed outcome from an error prefix and a separate Bundle flag. Carry the outcome with its Authority construction and assemble the Manifest row from that result. The unit and rehearsal rigs also repeat the shared-clock and Bundle setup, and the rehearsal can hold `Driver` directly. `crates/ezsdr-radio-uhd/src/provider/mod.rs:385` · `crates/ezsdr-radio-uhd/src/bundle.rs:111` · `crates/ezsdr-radio-uhd/tests/fake.rs:12834`

### Verification

The server’s PLL reopen, missing-PPS Connect refusal, and pre-`prepare` Manifest paths match their tests on inspection. The removed setter has no live code callers. `git diff --check` and `rules.py` with the four recorded test renames passed. All 122 new or retargeted mutation rows have unique anchors and are recorded as killed in the saved run. That run also records a survivor for the unchanged Phase 7 `G09`. I did not build, run hardware, or rerun mutations.
---- recheck-sol-terra.md

**Two of the three majors remain partly open.** The serial check closes the third. The fix also introduces a fresh-check blind spot when a count read is slow.

1. **Edge-wait deadline — partly closed. VERIFIED by code trace.** A poll stalled across a timely edge no longer immediately reports missing PPS; a wide *set-edge* bracket becomes void. A missing PPS with prompt reads is still judged after three attempts. A roughly one-second read returning the old latch is followed by another read, rather than resetting the deadline.

   The remaining sequence is: deadline at 1100 ms; an old-latch read starts at 1099 ms and returns just after 1100 ms; the edge occurs at 1101 ms; the next read returns the new latch at 1102 ms. Its narrow bracket crosses the deadline, but the code accepts the change without checking its relation to the deadline. Three such attempts can certify late edges instead of classifying them as ambiguous or late. `crates/ezsdr-radio-uhd/src/set_time.rs:217`, `crates/ezsdr-radio-uhd/src/set_time.rs:276`.

   A bracket **wholly** after the deadline is indeed unreachable: an old read starting at or after it returns `None` immediately; otherwise `lo` is before it. That does not make a *physical change after the deadline* unreachable—the crossing bracket above demonstrates it. A read beginning before the deadline and returning a new latch after it has the same ambiguity.

   Three consecutive slow reads cannot indefinitely postpone the deadline: it is fixed once per `wait_change` call. They can substantially extend refusal, however. With a one-second baseline read and three subsequent one-second old-latch reads, a missing-PPS attempt takes about four seconds; three attempts take about 12 seconds, excluding other calls, rather than the previous roughly three seconds in that scenario. This timing is **VERIFIED by code trace; INFERRED for actual UHD latency**. A device call that never returns remains unbounded. The real-clock missing-PPS path has the same classification as the manual-clock case, subject to call and scheduling delays.

2. **Fresh epoch check — partly closed. VERIFIED by code trace.** The original equal 500 ms step is detected when reads are prompt; a follower-only step is also detected. The successful attempt’s own edge bracket is retained, so a successful construction after a retry uses the correct origin. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:208`, `crates/ezsdr-radio-uhd/src/set_time.rs:309`.

   **New major — a slow fresh read can still certify the stepped clocks.** After construction, step both counters to 500 ms. Let each fresh read take one second and return that value within its host-time bracket; then perform a prompt comparison. The expected interval expands across the slow read and includes 500 ms, and the two clocks compare equal, so D1 can print `PASS` off epoch. The same issue applies to D2’s single count. Return **INCONCLUSIVE** when an individual read bracket is too wide to establish the 10 ms claim. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:95`, `crates/ezsdr-radio-uhd/tests/common/set_time.rs:216`. The code outcome is **VERIFIED**; that precise hardware delay and sample timing are **INFERRED**.

3. **Duplicate motherboard — closed. VERIFIED by code trace.** Equal serials produce `INCONCLUSIVE` before Authority construction and are printed; a serial read failure also produces `INCONCLUSIVE`. Distinct serials proceed. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:175`.

The single `TimeSetting` record has no additional sequential-path major: construction clears it first; a procedure refusal writes `Refused`; successful construction writes `Passed` or `AtOnce`; other early errors leave `Unset`. It is **not literally written once per construction**: successful and refused paths write twice, including the initial clear. `crates/ezsdr-radio-uhd/src/authority.rs:373`, `crates/ezsdr-radio-uhd/src/set_time.rs:318`.

The documented skew limit, trait and Python descriptions, fake preset instant, and shared rig were addressed on inspection. For the decision record, the removed ideal estimate was **1.01–2.01 seconds for a first-attempt pass**, excluding device calls and later Authority setup.

Reviewed the uncommitted diff matching the saved patch; `git diff --check` passed. No builds, hardware tests, or mutations were run.
---- recheck-sol-opus.md

# 8b-3 — re-check of the Sol fix round (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b3`, HEAD e4830a8d plus the uncommitted fix (= `diff-sol-fix.patch`). Built with the review target. `cargo test -p ezsdr-radio-uhd --lib set_time` passed 54/54, and `--test fake rehearsal_hw_time_set` passed 13/13. I ran no mutations and no hardware.

## Failing sequences, written before reading the fix

**M1, the edge-wait deadline.** The old latch value was sampled at some time `s`, at or before the end of its read `e`.
- S1, a stalled poll across a timely edge. The old latch is read and ends at 999. The edge comes at 1000. The loop sleeps until 1120. This must not count as a missing PPS: the next read sees the change. For the set edge, the bracket is then wider than 100 ms, so the attempt is void.
- S2, one slow read that returns the old latch. The read begins at `b`, samples early (the first of its two register transactions), and returns about 1 s later with the old value. This proves nothing about whether an edge came after `b`, so another read must decide.
- S3, a read that begins before the deadline and returns the new latch after it. This is a real edge. It is judged by its bracket and is not a missing PPS.
- S4, three slow reads in a row (about 1 s each, all returning the old latch). The deadline must not move. The wait must still end, at most one read past the deadline.
- S5, a missing PPS on the real clock. The refusal is judged: about 1.1 s per wait, three attempts.

**M2, the fresh check.**
- F1: both counts are set to 500 ms after `new`. The result must be FAIL.
- F2: only one count is stepped. FAIL, through the pairwise comparison or the host-clock check.
- F3: a fresh read is slow. The check must not widen until a step passes.
- F4: the Authority is built after a PLL retry. The edge used must be the edge of the construction that passed.

**M3, the serials.**
- P1: the same serial twice. INCONCLUSIVE before any time or source call.
- P2: a serial read fails. INCONCLUSIVE, not PASS.

## Verdict per Sol major

### M1, the edge-wait deadline: closed. VERIFIED by code trace.

`wait_change` (`crates/ezsdr-radio-uhd/src/set_time.rs:206-231`) now does four things:
- It fixes `deadline = seen_end + EDGE_WAIT` once (`:217`).
- It always reads after the sleep.
- It returns any change before it tests the deadline (`:223-225`).
- It returns `None` only when a read that began at or after the deadline saw the old value (`:226`).

That read sampled at or after `e + 1100`, which is later than `s + 1.1 s`. A healthy PPS has an edge in `(s, s + ~1 s]`, so `None` really shows a missing edge. Each sequence now behaves as follows:
- S1: the next read sees the change. The set edge's bracket is `(lo ≤ 999, hi ≥ 1120]`, more than 100 ms, so the attempt is void (`:277`). The first edge has no bracket check, and the straddle read guards it.
- S2: `lo` moves to the start of the slow read (`:229`), and the next read decides. Correct.
- S3: the change is accepted and judged by its bracket. UR-7a now says this explicitly (`design/18-uhd-radio.md`, UR-7a).
- S4: termination is bounded. See "New majors" below.
- S5: `ur_07a_n1_without_a_pps_is_refused_after_3_attempts` pins 3 × 1101 reads.

Under the old code, the new test `ur_07a_a_first_latch_read_that_stalls_across_a_timely_edge_is_not_a_missing_pps` fails, and N8B3C-49 kills the "deadline from `lo`" mutation.

Is "a change seen wholly after the deadline is unreachable" true? **Yes, VERIFIED.** `lo` starts at the start of the old read, which is before `seen_end` and so before the deadline. `lo` is reassigned (`:229`) only after the `before >= deadline` exit has not fired. So `lo < deadline` holds whenever a change is returned, and no bracket `(lo, hi]` lies wholly after the deadline. A bracket can still cross the deadline: an edge physically later than 1.1 s after `s`, within the 100 ms bracket limit for the set edge, is accepted. That is not a wrong outcome against the spec:
- UR-7e already states that a PPS not coherent with the 10 MHz is not detected, and a period over 1.1 s is such a PPS.
- The old code also accepted any edge up to 1.1 s.
- The judge still requires every latch to be 0 at that edge.

I classify the crossing bracket as a note, not a major. (Terra calls it partly open. I find no wrong outcome that the spec promises to prevent.)

### M2, D1/D2 pass with both counts stepped off the epoch: closed for the stated sequence, with a minor residual. VERIFIED.

`run_with` reads each device's `time_now` between `started` and `ended` (`tests/common/set_time.rs:217`). The expected count is `[started − hi, ended − lo]`, where `(lo, hi]` is the passing attempt's set-edge bracket (`TimeCheck::edge`). `judge` requires the count within ±10 ms of that range (`:95-101`).
- F1: `rehearsal_hw_time_set_two_devices_stepped_off_the_epoch_together_is_a_fail` gives FAIL "since the set edge", and N8B3D-25 kills the check's removal.
- F2: caught both ways.
- F4: `TimeSetting` is cleared at the start of each `new` (`authority.rs:376`), and `Passed` carries the passing attempt's own edge (`set_time.rs:298, 311`). Correct.
- Residual, F3 (minor; Terra rates it major): the tolerance is `10 ms + (hi − lo) + (ended − started)`, and neither width is capped. `hi − lo` may be up to 100 ms (MAX_BRACKET), and a fresh read may take about 1 s (a UHD reply timeout and retry, INFERRED). Minimal sequence: set edge bracket of 90 ms → `after_new` steps both counts by +80 ms → fresh reads prompt → the expected range holds 80 ms → PASS. Or: a prompt bracket, then each fresh read taking 1 s → a 500 ms step passes.
- Why minor: nothing on an X310 other than the test seam steps both counts by tens of milliseconds after `new`. A whole-second error is already caught by the procedure's own judge (latch exactly 0, `ta` within `[0, 1.1 s)`). The fresh check is a second defence, and its resolution only becomes coarser.
- Cheap fix, as `fresh_comparison` already does it (`:120-130`): reread when `ended − started > 10 ms` and end INCONCLUSIVE after `COMPARE_TRIES`. Do the same, or report INCONCLUSIVE, when `hi − lo > 10 ms`. Then the resolution is 10 ms plus at most 10 ms plus at most 10 ms.

### M3, D1 can certify one motherboard: closed. VERIFIED.

- P1: serials are read before any call (`tests/common/set_time.rs:175`), and a duplicate gives INCONCLUSIVE "the two args name one device … ONEBOARD" (`:190`). The rehearsal asserts that no `set_time*` or `set_sources` call was made, and N8B3D-27 kills the check. Both serials are printed in the head line.
- P2: a serial read failure gives INCONCLUSIVE (`:185-188`). This path has no rehearsal and no mutation row (minor).
- `UhdDevice::serial` reads `mboard_serial` through `uhd_usrp_get_rx_info` (`uhd.rs:783`), so it is the motherboard's serial (VERIFIED in code; not run on hardware).

## New majors introduced by the fix

**None found.**

- **The deadline origin cannot be postponed indefinitely. VERIFIED.** `deadline` is a `let` before the loop (`set_time.rs:217`) and is never reassigned. Each iteration either returns or advances the host clock by at least `POLL`. A wait ends by `deadline + one read + POLL`.
- **The refusal can take longer than before, but only when reads are slow, and by a bounded amount.** S4 with 1 s reads takes about 4 s per wait against about 2 s before: the initial read adds itself, plus at most one extra read. With prompt reads it is the same about 1.1 s per wait. Bounded, so not a major. INFERRED for actual UHD latencies. A call that never returns was unbounded before as well.
- **The single `TimeSetting` record: correct on every path. VERIFIED.**
  - Every construction starts with `Unset` (`authority.rs:376`), before the length check.
  - A refusal writes `Refused` once (`set_time.rs:318`).
  - A failed device call leaves `Unset`, pinned.
  - A pass followed by a failed first anchor leaves `Unset`, pinned by `ur_07a_a_first_anchor_that_fails_after_a_passing_procedure_leaves_no_record`.
  - A successful construction writes `AtOnce` or `Passed` (`authority.rs:502`).
  - The only callers are the Authority and the procedure. The removed setters have no remaining references (grep `set_time_check|time_setting_unjudged|time_unjudged` over `crates/`: no hits).

  "Written once" means one outcome per construction, on top of the initial clear.

## Minors

1. **Mutation gap: a read that samples early and returns late has no test.** The fake's `slow_latch_read_from` samples at the end of the stall (`device.rs:1782-1795`). So no test has a slow read that returns the old latch across the deadline, and these mutations would likely survive (not run):
   - `before >= deadline` changed to `after >= deadline` (`set_time.rs:226`). On hardware this gives a false missing PPS after a slow read that returns the old value (S2).
   - The deadline test moved above the change test.

   Suggested fix: a fake knob that samples at the start of the stall, one test through the procedure, and the two rows.
2. **`TimeSetting::Unset`'s doc** (`bundle.rs:36`) does not list "the procedure passed but the Authority then failed" (the first anchor). The spec's "Unset after any other end" covers it.
3. The serial-read-failure path has no rehearsal and no row (see M3, P2).
4. **The UR-7e text reads correctly.** The bracket is capped at 10 ms by the reread, so the lead that can pass is at most about 20 ms. One could state that figure.
5. **For the decision record:** the removed UR-7d estimate said a passing first attempt ideally takes 1.01 s to 2.01 s of host time in its polls, excluding device calls and the Authority's later setup.

Not checked: hardware, mutation runs, the `uhd` feature build, and the Python suite. The docstring change was checked on inspection only.

---- recheck-final-terra.md

**The fix is closed on the requested behavior, with one test-plan item partly closed. No new major findings.** This is a read-only review; I did not run tests or mutations.

- **Stepped counts and slow fresh read — partly closed.** **VERIFIED:** the 10 ms cap prevents a wide fresh read from producing PASS; a prompt equal-step mismatch produces FAIL. The rehearsal uses a 5 ms read with a reduced 4 ms cap, though the disposition requested a **1 s read with the actual cap**. It exercises the cap logic but does not reproduce that exact sequence. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:264`, `crates/ezsdr-radio-uhd/tests/fake.rs:13023`, `plan/maintenance/tools/mutations.json:36050`.
- **Wide set-edge bracket — closed.** **VERIFIED:** widths over the cap make the count check INCONCLUSIVE; exactly 10 ms and one nanosecond over are checked. The procedure rehearsal uses a reduced cap. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:83`, `crates/ezsdr-radio-uhd/tests/fake.rs:13039`.
- **Demonstrated mismatch with a wide bracket — closed.** **VERIFIED:** the independently failed comparison remains FAIL, with a rehearsal and N8B3D-32. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:265`, `crates/ezsdr-radio-uhd/tests/fake.rs:13049`.
- **Early sample, late return — closed.** **VERIFIED:** the fake samples before sleeping; the test checks that the next read may observe the change. Rows N8B3C-52/53 target both requested wrong orderings. `crates/ezsdr-radio-uhd/src/device.rs:1809`, `crates/ezsdr-radio-uhd/src/set_time.rs:859`.
- **Failed serial read — closed.** **VERIFIED:** it is INCONCLUSIVE before source or time calls, with a rehearsal and N8B3D-31. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:191`, `crates/ezsdr-radio-uhd/tests/fake.rs:13065`.
- **Other recorded items:** **VERIFIED:** the unset-state documentation is corrected, and UR-7e’s approximately 20 ms follows from a bracket of at most 10 ms plus the 10 ms outside-bracket bound. The runtime estimate remains an orchestrator landing action, as recorded. `crates/ezsdr-radio-uhd/src/bundle.rs:35`, `crates/ezsdr-radio-uhd/src/set_time.rs:144`, `design/18-uhd-radio.md:220`.

**Hardware cap:** **INFERRED:** yes, a healthy pair *can* be INCONCLUSIVE on every run if scheduling delays or repeated control-mutex contention consistently make an edge bracket or fresh-read bracket exceed 10 ms. The stated 0.1–1 ms Ethernet reads make that unlikely under normal conditions, but do not guarantee it cannot happen; the measured fresh-read width includes mutex wait and host scheduling. `crates/ezsdr-radio-uhd/tests/common/set_time.rs:232`, `crates/ezsdr-radio-uhd/src/uhd.rs:877`. Hardware results are needed to establish frequency.