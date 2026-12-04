# overflow_restart — reviews (Sol plan, plan re-check, A1–A3 sub-step reviews and re-checks, Sol code review and its re-checks)

---- sol-plan.md

**Test-plan verdict: revise before implementation.** Keep the settled `G + w` rule and packet-based wait. Fix the stop and parity sequences, and rehearse the S4, S9, and record boundaries through their real entry paths. I reviewed `work/8b5` at `925781e5` read-only. I checked existing mutation anchors without applying mutants. I ran no builds, tests, or hardware trials.

## Major

1. **T3 rejects correct long-block behavior.** At 1 MS/s with a 65,536-sample block, return an overrun, book Stop and Start inside the next receive, then return only `Timeout`. T3 keeps the stop deadline at `cut + 4.996 ms + 1 ms` and the existing loop gives up after ten turns. The unchanged silence rule permits the stop only at `cut + 68.536 ms` or later. Assert the first turn observes the booking, then assert the physical stop at the silence boundary and the successor at its RM-25 origin. Plan T3 (`test-plan.md:98`) · Existing turn loop and deadline (`crates/ezsdr-radio-uhd/src/provider/rx.rs:4256`) · Silence rule (`crates/ezsdr-radio-uhd/src/provider/rx.rs:638`)

2. **T9 needs a sample-exact second fault.** Inject the first overrun at sample 0. If the second Mock fault is scheduled at 144 ms, its restart target is sample 288,996, while the FakeDevice fires its second scripted fault from the advanced cursor and restarts at 289,992. If the second Mock fault is scheduled at 145 ms, four samples can publish before it, breaking the one-summary premise. Schedule the second fault at 144,996 samples for the equal-jump comparison. Use a separate Mock case strictly inside the gap to pin the later restart and incremental loss. Apply the same timestamp correction to the overrun-then-sequence case. Plan T9 (`test-plan.md:50`) · Parity fault schedule (`crates/ezsdr-acceptance/tests/parity.rs:1148`) · Fake cursor (`crates/ezsdr-radio-uhd/src/device.rs:2091`) · Mock fault target (`crates/ezsdr-mock-radio/src/lib.rs:776`)

3. **The plan confuses a packet timeout with a whole-call deadline.** Start a normal 65,536-sample receive at 1 MS/s and book Stop after the first packet. With healthy packets spaced 1.996 ms apart, the receive can keep collecting for about 66 ms while every packet meets `w = 4.996 ms`. The owner cannot read the booking during that call. UR-17 therefore cannot promise that every booking is read within one packet plus allowance. T20’s uniform 6 ms latency can cause an initial timeout and then deliver a full block. It never forces a late *second* packet. Script that packet separately, require a short nonempty block, then contiguous recovery. In S12, use a 1,996-sample packet, honor the passed timeout, and keep the booking inside the call. Provider call (`crates/ezsdr-radio-uhd/src/provider/rx.rs:262`) · Fake packet loop (`crates/ezsdr-radio-uhd/src/device.rs:2154`) · Plan S10–S12 (`test-plan.md:82`) · [UHD 4.10 packet loop and timeout handling](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/include/uhdlib/transport/rx_streamer_impl.hpp#L143-L173)

4. **The plan can pass with the wrong stream’s packet size.** Run RX1 at 1 MS/s with a packet size of 500, then reopen its streamer with a packet size of 1,996. With a large block, the waits must change from 3.5 to 4.996 ms. A read before open can return zero and select the 68.536 ms fallback. A read from RX0 or a cache carried across reopen can supply the wrong wait. T2 varies block size on one stream, and T19 exercises channel count in the models. Neither observes this wiring. Assert the first actual `rx_recv` timeout on each side of a reopen using the existing spy. Plan C3, T2 and T19 (`test-plan.md:27`) · Configure before segment start (`crates/ezsdr-radio-uhd/src/provider/rx.rs:439`) · Packet size is keyed by streamer (`crates/ezsdr-radio-uhd/src/uhd.rs:1003`)

5. **The S9 rehearsal can pass with the wrong booking window.** At 10 MS/s, book at `result.before + 44,800,399 ns` and again at `+44,800,400 ns`, with a successful stop pair inside its independent deadline and no intervening samples. The outcomes should be A and `S9_NEAR_RESTART`. T5 pins the arithmetic separately, and the threaded FakeDevice test retries and accepts an early A. Both can pass with a stale classifier input. The FakeDevice rehearsal also defaults to unknown packet size, giving it a different actual wait from the tool’s calculation. Book both sides with controlled stamps through the verdict path, and set the fake packet explicitly. Keep the stop-pair check. A long-block silence can still delay the physical stop beyond UHD’s 50 ms restart even when the booking itself fits. Plan hardware audit and OVR-19 (`test-plan.md:124`) · S9 classification (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:295`) · Fake rehearsal and retries (`crates/ezsdr-radio-uhd/tests/fake.rs:12309`)

6. **The tools’ fixed packet-size assumption can produce a false pass.** At 1 MS/s with a reported packet size of 1,000 and a block of 2,000, the provider uses `w = 4 ms`. Feed S4 and the record a 144.5 ms restart. S4 can report within bound and the record can report `139.504 ms ≤ G` using the tools’ assumed 1,996 samples. The actual stream exceeds its bound by 0.5 ms. O3 settles the reference packet size. Add a mismatch case and make the verdict conditional on that reference applying. S9’s existing probe already records packet size and timeout. A larger actual packet can make S9’s assumed booking window too wide. Plan C4/O3 (`test-plan.md:30`) · S4 comparison (`crates/ezsdr-radio-uhd/tests/common/s4bench.rs:712`) · Record value (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2783`) · Probe fields (`crates/ezsdr-radio-uhd/tests/common/probe_device.rs:637`)

7. **The differential test retains a whole-request device model.** Give its scripted device a 1,996-sample packet size, start a 65,536-sample receive at 1 MS/s, and book while packets arrive. The script still waits for the entire request at `ready` and ignores `one_packet`. It can return `Timeout` with packets available and move a publication across the booking, while the oracle checks exact block sequences. Advertising a packet size and adding `timeout` to the restart do not reconcile those models. Pin the actual wait at the overflow call and preserve the differential test’s ordering coverage. Plan C8/S13 (`test-plan.md:34`) · Scripted receive (`crates/ezsdr-radio-uhd/src/provider/rx/differential.rs:967`) · Exact block comparison (`crates/ezsdr-radio-uhd/src/provider/rx/differential.rs:398`)

## Hardware-test audit

| Ignored entry point | Rehearsal result |
|---|---|
| `hw_s4_overflow_gap` | **Gap.** T17 supplies synthetic verdicts and T16 supplies an exact-bound fake trial. Drive the fake through the verdict on both sides and assert the effective block length reaches it. Include 144.5 ms at 1 MS/s and 144.0 ms at 10 MS/s in one run. The largest raw time passes while the lower raw time violates its own cell’s bound. Hardware entry (`crates/ezsdr-radio-uhd/tests/hardware.rs:4103`) · Plan T16–T17 (`test-plan.md:70`) |
| `hw_measurements_record` | **Gap.** T15 is a good synthetic comparison, including the change in which rate controls the result. It bypasses extraction from a FakeDevice Run. Keep the 1 ns synthetic case and rehearse the real builder at the bound and one sample above it. Also run the companion-TX observation through the changed extractor. It shares the extractor and emits no comparable bound. Hardware entry (`crates/ezsdr-radio-uhd/tests/hardware.rs:2346`) · Companion caller (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2964`) |
| `hw_s9_restart_booked_after_an_overflow` | **Gap.** Neither a pure window calculation nor an early A plus a truncated trace books both sides of the changed threshold. See major 5. Hardware entry (`crates/ezsdr-radio-uhd/tests/hardware.rs:4135`) |
| `hw_b5_overflow`, `hw_56_stop_lag`, `hw_ur17_receive_call_duration` | **No changed expectation from this rule.** B5 prints the overflow evidence. The stop-lag probe records timestamps. The raw call-duration probe passes a 1 s timeout and compares observed timing with request fill time. Update B5’s stale comment. B5 (`crates/ezsdr-radio-uhd/tests/hardware.rs:135`) · Stop lag (`crates/ezsdr-radio-uhd/tests/hardware.rs:2135`) · Raw call duration (`crates/ezsdr-radio-uhd/tests/hardware.rs:2203`) |

## Minor

- **Rounding and observation gaps.** T1’s grid-bottom case is useful, but its listed x3xx rows have integral sample spans at the proposed roots. Add a truly fractional ratio. O8 needs no new harness to exercise the fake’s clock rate. At 184.32 MHz and 1.92 MS/s, `w = 744,576 ticks = 4,039,583⅓ ns`. Flooring both conversions loses one tick. Set a behind-reader call one tick past a sample edge so that loss moves the restart by one sample. T6 should also use distinct host and root clock values. T16’s exact equality requires the recorded resume and the overflow call to see the same device tick, so control or observe both. Fake config (`crates/ezsdr-radio-uhd/src/device.rs:401`) · Duration conversion (`crates/ezsdr-radio-uhd/src/device.rs:1376`) · Provider conversion (`crates/ezsdr-radio-uhd/src/provider/core.rs:1022`) · Plan T6/T16/T18 (`test-plan.md:70`)
- **Test the missing resume row through extraction.** Remove the row from otherwise valid overflow evidence and assert `Incomplete` at the trial boundary and `Unmeasured` at the record boundary. The current trial class is decided separately from estimate availability. A pure estimate test can pass while the trial still reports `Success`. Verify that an old first-sample estimate cannot enter through either extractor caller. Trial classification (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2679`) · Record completeness (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2776`) · Plan T18 (`test-plan.md:76`)
- **Mutation intents and anchors.** The named current anchors I checked match once on this checkout. At A1, `None => span,` and N108-03’s inline allowance expression disappear, as does N108-110’s copied S9 formula. Retarget or retire them in A1 and change N108-01’s renamed test filter. At A3, P801’s `samples.div_ceil(1_000)` disappears with the old estimate. Retarget it to the root-to-sample ceiling, carry along the P795/P796/P801 filters if T18 is renamed, and update N108-60’s value source and killer together. In N108-12, keep the `old2`/`new2` edit consistent with whether the replacement still uses `gap_ticks`. Final new-token uniqueness is pending implementation. Plan mutation table (`test-plan.md:146`) · Receive anchors (`plan/maintenance/tools/mutations.json:27219`) · Estimate anchors (`plan/maintenance/tools/mutations.json:8058`)
- **Several named killers need stronger assertions.** OVR-19 can survive an early S9 A. Assert the actual window, which is 138 ms with matching fake and tool waits. OVR-12 needs the real extractor case because T18 can pass with an already-extracted resume argument. S4B-04 needs equality in nanoseconds in its selected test. The current fixture works in whole milliseconds. S14’s literals catch stale arithmetic. An identical private formula can pass every literal, so verify delegation at each production call site. Plan S14 and rows (`test-plan.md:92`) · S4 equality fixture (`crates/ezsdr-radio-uhd/tests/common/s4bench.rs:1000`)
- **Spec inventory needs two additions and one correction.** In Vision §13, clarify that the declared profile value is the fixed part and cite RM-17 for the full bound. In spec 07’s test table, qualify the 140 ms “restart gap” as `G`. Spec 18 already appears in the amendment list, but its new UR-17 wording must distinguish the per-packet timeout from whole-call elapsed time, and its S12 test row must update the sequence as well as the name. The bench runbook still tells operators to use the first-sample estimate and compare against 140 ms. Vision §13 (`design/vision/03-simulation-mock-and-time.md:63`) · Spec 07 test row (`design/07-radio-model.md:437`) · Spec 18 S12 row (`design/18-uhd-radio.md:717`) · S4 bench runbook (`plan/phase8/bench.md:1502`)

## Sub-steps and decisions

- **A1 is red as written.** T3 contradicts the silence rule. Stage the affected filters and anchors here, and land normative RM-17 with its model behavior in A2.
- **A2 is red as written.** T9 needs sample-exact scheduling and S13 needs a consistent scripted device. Keep the capability assertion on `G`. The existing Mock `gap_ns()` also feeds that assertion, so a blanket update of the helper to `G + w` would break it. Mock capability assertion (`crates/ezsdr-mock-radio/tests/mock_radio.rs:728`)
- **A3 is incomplete as a green checkpoint.** Update both extractor callers and exercise the flags, rows and verdicts at the real boundaries above. Run the timing-dependent rehearsals 20 times as AGENTS requires. The S9 rehearsal uses real booking stamps even with a manual device clock. **A4** can be a green documentation checkpoint with the field comment and schema regeneration together. Rows affected by earlier commits belong with those commits. Plan staging (`test-plan.md:36`) · Review and timing rules (`AGENTS.md:142`)
- **Settled.** The owner adopted P, kept `G` as the capability, accepted the Mock loss at `G + w`, and retained the cut cap and recorded resume. O1 keeps exact 1,996-sample arithmetic. O2 uses block length for a zero packet report. O3 uses 1,996 as the tools’ reference. O4 subtracts each cell’s wait before taking the maximum. O5 leaves medians to the next bench rerun and the owner also approved the small-buffer cell. O6 records the long-block S9 change. Default-block thresholds also move by 400 ns at 10 MS/s and 40 ns at 100 MS/s. O7/O8 retain two channels, the second parity rate and the 184.32 MHz case when the existing harness suffices, otherwise the implementer records the reason. Owner log (`design.md:439`) · O1–O8 dispositions (`decisions.md:1`)
- **One evidence correction for KL-15.** The “≤92 ms” figure applies to the median-derived estimate. The raw maximum is 158.857 ms. Even with the proposed 65.868 ms minimum offset, that trial gives an upper estimate of 92.989 ms. Send the distinction back to the owner before printing a limit for the whole cell. The source verifies per-packet waits and a 50 ms device restart timer. Coverage of notices later than one wait and of the second channel remains inferred, as the owner’s log records. Raw trial (`~/.cache/ezsdr-bench/2026-12-02-pack/4b/hw_s4_overflow_gap.36.log:12`) · Fable evidence (`fable-review.md:21`) · [UHD 4.10 restart timer](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/rfnoc/radio_control_impl.cpp#L99-L125)
---- opus-recheck.md

# overflow_restart: Opus re-check of test plan v2 (read-only, tree `925781e5`, 2026-12-03)

Verdict: **v2 closes P1, P2, P3, P5, P8 and P10. P4, P6 and P7 are not closed.** Three majors and one borderline major (M4) follow. Each fix is small and needs no new design. Nothing was built or run.

## 1. My own failure scenarios (written before reading sol-plan.md and test-plan.md)
- F1 long-block stop: B 65 536 @ 1 MS/s, cut c, the last packet arrives at c + 60 ms (inside span 68.536). The wait is min(w, c+span−now) = 5 ms. Wrong: the silence test uses w, so the stream ends at c + 5 ms and the tail is lost.
- F2 parity with a cut pending: an overrun call made with a cut in reach is handed min(w, …), not w. The fake restarts earlier than the Mock does.
- F3 parity rounding: the Mock uses ns_to_v(G+w) and the fake uses ticks_of(G)+ticks_of(wait). At a fractional ratio this can put them one sample apart.
- F4 late 2nd packet in one call (block > packet): the 2nd packet arrives more than w after the 1st. Wrong: the timeout is applied to the whole call, giving a Timeout or a lost partial block.
- F5 packet size per stream: stream 1 is reopened with a new spp, or stream 1 reads stream 0's spp. Wrong: a stale or foreign w.
- F6 S9 boundary: post-stamp at before + window − 1 ns gives A, and at window gives NEAR. Wrong: the classifier is fed a block-based window.
- F7 tools with the constant 1 996: the device reports 1 000, the bound is 144.0 ms, and a 144.5 ms trial passes against 144.996.
- F8 differential: the scripted device keeps its whole-request model while w < block. This gives Timeout chains and reordered publications.
- F9 record from a real Run: the `rx_stall` row is written before the sleep, so the resume reads as the stall start. Hand-built JSON passes.
- F10 184.32 MHz: the ns floor in uhd-rx and the ticks floor in the fake lose one tick, and the restart moves one sample.

Every scenario is covered by v2 except F5 (stream half), F8 and F9 (T6 half). F2 is a note.

## 2. P1–P10

| # | Status | Reason |
|---|---|---|
| P1 | **closed** | T3 (§3) now books the stop in [cut + block-based span, + 4.996 ms], raises the turn bound to 25, and keeps the RM-25 origin `cut + max(B,P) + 13 ms`, matching `control.rs:240`. The stop is the untimed `rx_stop` in `try_end` (`rx.rs:302-340`), so `issued` is the silence boundary. Minor: "(asserted 4 996 000 ns)" must apply only to the booking call. Every later call has a cut pending, gets min(w, cut+span−now) (1.004 ms at B 2 000) and would fail on correct code. |
| P2 | **closed** | Checked against the code. The fake fires its 2nd `Overflow(ZERO)` at the next call from cursor 144 996 (`device.rs:2083-2104`). The Mock fault at 144 996 µs gives kf = max(k(f), next) = 144 996 and a target of 289 992 (`mock-radio lib.rs:776-783`). The sequence case gives 146 996 on both. T9b's 244 996 / incremental 100 000 is right. |
| P3 | **closed** | T20 scripts a separate late 2nd packet, and uhd-rx publishes each call as one block (`rx.rs:676-760`), so a short 1 996 block is observable. S12 honours the passed timeout. §8 drops the booking-latency promise. One minor contradiction remains: §8 line 225 still says "becomes within one packet plus the allowance", while line 231 says the sentence is removed. Keep 231. |
| P4 | **not closed** (M1) | The reopen and cache halves are fine. The wrong-stream half cannot fail. |
| P5 | **closed** | Literals checked. s9_classify's A test is strict `post < before + window` (`s9bench.rs:318`), so 44 800 399 gives A and 44 800 400 gives NEAR. The window at 10 MS/s is 50 − 3.1996 − 2 = 44.8004 ms. The rehearsal asserts `S9Outcome.window_ns` = 138 ms, which exercises `s9_trial_with`'s wiring (`s9bench.rs:563`), not only the arithmetic. Minor: `fake_restart_after_ns(rate_hz)` cannot know the fake's packet. Pass the packet so it is not a hidden 1 996 constant (C4), and keep it independent of the code path it checks. |
| P6 | **not closed for S9** (M3) | S4 (T17b) and the record (T15b) are killed. S9 is not. |
| P7 | **not closed** (M2) | Option A's premise is false and the fallback is unsound. |
| P8 | **closed** | §5 is rebuilt. T15b goes through the real builder at the bound and one sample above. T15c covers the companion extractor. T17/T17b book both cells on both sides. The B5 comment is handled. |
| P9 | **closed except T6 / OVR-11 (M4) and T22's open expectation** | The fractional and 184.32 MHz literals are right: ceil(1996·3125/6) = 1 039 584; 1996·96 + 552 960 = 744 576 ticks. Every §0 row was recomputed and matches. |
| P10 | **closed with one move** | See §5. |

## 3. Majors

**M1 (P4): T2b cannot kill "w read from stream 0".**
- Sequence: a two-stream rig on the `LockSpy` with `report_rx_packet_max(500)`, stream 1 begins, and uhd-rx wrongly calls `rx_packet_samples(0)`.
- Wrong outcome that passes: the spy's override returns the same value for every stream and whether or not the streamer is open (`test_support.rs:818`, `rx_packet_max.unwrap_or_else(...)`). The wrong read therefore also yields 500 → 3.5 ms, and T2b is green. Its fallback ("stream 0 runs beside with its own recorded timeouts") does not help, because both reads return the same value.
- Fix, with no new scaffolding: put the wrong-stream half on the plain fake (`FakeConfig { rx_packet: Some(500) }`) with stream 1 open and stream 0 not open. `FakeDevice::rx_packet_samples` returns 0 for a stream that is not open (`device.rs:1987-1991`), so a stream-0 read falls back to the block and gives 5 ms ≠ 3.5 ms. Keep the 500 → 1 996 reopen half on the spy. For the same reason T2c (read before open) must use the fake's config, not `report_rx_packet_max`, which answers before open.

**M2 (P7): the C8 plan for the differential is wrong both ways.**
- Option A claims "latencies stay below w, so the block sequences are unchanged". That does not hold. After every overrun uhd-rx calls in one-packet mode (`rx.rs:282-283`, `stream.one_packet`). A per-packet scripted device that honours `one_packet` returns at most one packet on the stream's grid, so the restart block is short (≤ 1 996). The oracle compares exact block sequences (`differential.rs:398`) and has no short restart block, so it goes red on correct code.
- The fallback ("whole-request model, report the real packet size") is Sol's M7 itself. With P = 1 996 and B = 65 536, w = 4.996 ms, while `ready` is the whole request about 65.5 ms out (`differential.rs:1023-1031`). Every call becomes a chain of Timeouts, and the bookings' order relative to the publications moves.
- Recommendation (leanest correct): leave the scripted device's `rx_packet_samples` at 0 (`differential.rs:938`). Under C2 its wait stays block + 3 ms and its whole-request model stays consistent. Change only its restart to `f + G + wait handed` (`differential.rs:1015`) and add the recorded-wait assertion. The packet-based wait's ordering is pinned at unit level by T3, T12, T20 and S12. State that layer 3 does not exercise w < block, and why. OVR-18 stays killable through the restart.

**M3 (P6): OVR-20's S9 site has no killer.**
- Sequence: mutate `s9_trial_with` so the span uses 1 996 instead of the probe's recorded `packet_samples` (`probe_device.rs:638-650`).
- Every S9 rehearsal in v2 runs the fake at `rx_packet: Some(1_996)`, so the constant equals the recorded value. T5 calls `s9_span_ns` with the packet as a parameter, so the call site is never reached. The mutant survives.
- Fix: add one fake S9 rehearsal at `rx_packet: Some(1_000)`, with the helper given 1 000, asserting `window_ns`. Recorded packet: window = (G + 4.0) − 4.0 − 2 = 138.000 ms. Constant: 144.0 − 4.996 − 2 = 137.004 ms, so the mutant goes red. Also split OVR-20 into three rows (S4 → T17b, record → T15b, S9 → this rehearsal). One row mutates one site.

**M4 (P9, borderline major): T6 cannot do what OVR-11 needs it to do.**
- In the `rx.rs` unit rig, `core.now()` reads the `ManualTimeAuthority` (`core.rs:985-986`; `test_support.rs:49`). `HostClock::sleep` advances only the host clock (`host.rs:321-329`).
- So after the stall, `resumed` equals the stall start whether the row is written before or after the sleep. T6's expectation "stall start in root + duration" is red on correct code. If the test is relaxed to the static value, it cannot tell OVR-11 from correct code.
- OVR-11 lists only T6 as killer.
- Fix: make T16 OVR-11's killer. T16 runs on the fake, whose count follows the host clock (`device.rs` `count_at(.., host.now())`; INFERRED: the Run's time follows the device count). A row before the sleep shifts `restart_ns` by the 300 ms stall, far from 144 996 000. Reduce T6 to the row's presence, its fields and its order after the sleep, or drive the root inside a host-sleep hook if one exists. The "no row before the sleep ends" check needs a concurrent observer, so drop it.

## 4. Other findings (minor / note)
- minor: T22's expectation is left to the run ("if it shows…, fix the fake: carry ticks"). The `Device` trait carries a `Duration` (`device.rs:212`), so the fake cannot receive ticks. Decide now:
  - `recv_timeout` converts ticks→ns with a ceiling (today it floors, `rx.rs:556`), so the handed wait is ≥ w.
  - Assert in `rx.rs` that the handed ns is 4 039 584 at 184.32 MHz / 1.92 MS/s, and in `device.rs` that the restart sample comes from that ns.
  - Add a mutation row on the ceiling.
- minor: T17 gives `S4Run` a `block_len` while T17b and C4 read `block_len` per trial from `first_rx_block`. That is two sources for one fact (maintainability §2). Keep only the recorded one.
- minor: T18c must tell a recorded `packet_samples: 0` (C2 fallback, valid on default fakes) apart from a missing field (Incomplete). Otherwise every default-fake overflow trial becomes Incomplete in A3.
- minor: OVR-21's production half ("`first_rx_block` omits the fields") is killed by T2c and T16, not T18c, which uses synthetic evidence. Put T2c and T16 in its filter.
- minor: `rx_fault_pair_uhd` gaining `rx_packet: Some(1_996)` changes all four callers, including `vh_8_an_abort_in_a_gap_…` (`parity.rs:1262-1267`, a 10 000-sample call now spans packets). Add those callers to the §6 audit, or pass the packet only from the jump cases.
- note: F2. With a cut in reach, the fake restarts at G + min(w, …) and the Mock at G + w. This is unobservable here, because the cut precedes any restart (≥ 140 ms) and a 2nd stop clears UHD's queued START (`rx.rs:304-334`). RM-17's text must say "at the latest", and no parity test should place an overrun with a cut within span.
- note: T23's source scan is pattern-based and brittle. It is acceptable as OVR-22's killer, but list its patterns in the test, not in prose.
- note (note 51): the T5b fake rehearsal and the S12/T3 manual-clock sleeps run at real speed. No wall-clock oracle was found in v2's assertions. The S9 rehearsal's cell (A or NEAR) still depends on real stamps, so assert only `window_ns` and the stop-pair presence there, with an `infra::timing` marker if a cell is asserted.

## 5. Do the sub-steps leave the tree green?
- **A1**: green, provided T5b's fake-rehearsal half moves to A3. In A1 the fake still restarts at G, so a plan at G + w overstates the window by w: 138 vs 133.004. The classifier half stays in A1. The default rigs (P unknown → fallback) keep 5 ms and 68.536 ms. The parity and differential rigs report 0 and are unchanged.
- **A2**: likely green. The fake S4 and record rehearsals assert completeness, not the value (`fake.rs:13116`, `13137`). The fake's restart grows by 68.5 ms at B 65 536 with P unknown, which leaves a complete trial complete. `bench1115_skip_probe_…` (`fake.rs:12204`) is "cannot tell" until run. With M2's recommendation, the differential stays green in A2.
- **A3**: green once OVR-11 (M4), OVR-20 (M3) and N108-60 / P795 / P796 / P801 move with it.
- **A4**: green (text and schema regeneration only). Fix §8's UR-17 line-225 contradiction there.

## 6. The plan's five "could not close" items
The plan has no list under that name. I took its five conditional exits.
1. **T16 exact or "within one sample"**: keep it exact. Between the row and the overflow call the reader thread is busy, and the manual clock advances only while every participant is idle (`host.rs` M2/M5). Equality is the expected outcome, and a miss is a finding, not a reason to relax.
2. **T2b per-stream scaffolding**: none needed. Use the split in M1 (fake for the stream half, spy for the reopen half).
3. **C8 option A or fallback**: neither. Packet 0 in the scripted device, plus the `+ wait` restart and the recorded-wait assertion (M2).
4. **T19 two channels**: keep the fake case (`FakeConfig` channels are cheap). Keep the Mock case only if 8b-5's layout selector already gives two channels on one stream; otherwise drop it with one line, because the function has no channel parameter.
5. **T22 rounding**: settle it now with a ceiling in `recv_timeout` and the two assertions (§4, first bullet).

P11 (KL-15's number) is the owner's and does not affect code or tests.

---- terra-recheck.md

**Verdict: not closed.** The revised plan repairs much of the original review, but its proposed tests still leave stream identity and real tool wiring unproved, and A1 is not a green checkpoint as written. The most consequential gaps are below.

**Major findings**

1. **The stream-identity test can pass when RX1 reads RX0’s packet size.** Open streams 0 and 1 with different packet sizes; have RX1 incorrectly read stream 0. The wait and restart bound for RX1 are wrong, but T2b permits a spy with one shared packet value, so both reads return the same answer. The existing `LockSpy` override is shared, not keyed by stream. Require distinct simultaneous values and assert the requested stream ID, then reopen RX1 with a third value. Plan T2b (`test-plan.md:121`) · LockSpy (`crates/ezsdr-radio-uhd/src/provider/test_support.rs:817`)

2. **The S9 boundary test can pass while the real run supplies a stale window.** A real run calculates the wrong window, then passes it to an otherwise correct `s9_classify`; T5 tests the arithmetic separately and T5b supplies controlled classifier inputs. Both can pass while the hardware verdict misclassifies a booking. Exercise both boundary stamps through the production path that obtains the recorded packet, computes the window and calls the classifier and verdict. The real path makes those separate calls. Plan T5b (`test-plan.md:125`) · S9 run path (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:595`)

3. **The record rehearsal does not specify a real FakeDevice Run.** Produce a Run whose actual resume row and stream packet size differ from an assumed value; a builder that extracts the wrong row can still pass T15b if the fixture is a fabricated “fake overflow Manifest.” Require a Manifest produced by a completed FakeDevice Run, verify its unmodified extraction, then change only its resume row by one sample for the boundary case. Do the same for the companion-TX caller. Plan §5 (`test-plan.md:169`)

4. **A1 contains tests for behavior deferred to A3.** Run A1’s T23 before the S4 and record callers are changed: its requirement that *each* caller invoke the shared function fails. A1 also schedules the full T5b, including the fake’s 138 ms window, while moving the fake S9 restart helper to A3. Split those tests by checkpoint or move their required wiring into A1. Plan A1–A3 (`test-plan.md:56`) · T23 (`test-plan.md:133`)

**Other findings**

- **Minor — T3 and T14 have incorrect assertions.** T3 says every subsequent timeout is 4.996 ms, but a pending cut reduces it near `cut + span` and the 1 ms floor applies. Assert the initial no-cut timeout separately and calculate the later expected sequence. T14’s `c + 4,000 ns` point does not distinguish a correct 5 ms quiet span from a 4.996 ms span: both return 4.996 ms there. Add `c + 4,001 ns` or later. T3 (`test-plan.md:120`) · T14 (`test-plan.md:82`)
- **Minor — S12’s timing is contradictory.** It says the call begins 2 ms before packet completion, then says completion is at +3 ms. Specify one timeline and ensure the booking is inside the call. T20’s spy returns an already assembled short block; it tests provider handling, but alone cannot prove a device actually applies a timeout to the late *second packet*. Pair it with a per-packet device test. Plan S10–S12 (`test-plan.md:104`)
- **Minor — T22 identifies a real rounding boundary but its proposed repair is underspecified.** The fake receives a `Duration`, not root ticks. Simply saying “carry ticks, not ns” does not explain how the exact count crosses that interface. Pin the expected sample with literal tick arithmetic and choose an explicit rounding or representation contract before prescribing the fix. Plan T22 (`test-plan.md:130`) · Fake conversion (`crates/ezsdr-radio-uhd/src/device.rs:1376`)
- **Minor — timing claims conflict.** §3 says no test reads wall time, but T5b’s fake rehearsal uses real booking stamps and threads. Twenty repetitions do not turn scheduling delays into a note-51 infrastructure bound. Identify timing-dependent waits and mark timeout/load failures as infrastructure errors; retain the controlled boundary test for the assertion. T16’s conditional one-sample relaxation must also report which condition was used. Plan §3 (`test-plan.md:63`)
- **Minor — mutation intent.** OVR-20 does not establish S9’s *production* recorded-packet wiring: T5 is arithmetic and T5b can inject the correct window. T14 does not kill replacing quiet span with `w` at its claimed distinguishing point. OVR-22’s source scan proves named textual calls, not necessarily that their results determine the wait; retain behavioral caller tests. N108-110 is described both as retired and retargeted; choose one disposition. Rows (`test-plan.md:190`)

**P1–P10**

| Finding | Status | Reason |
|---|---|---|
| P1 | **Not closed** | T3 now recognizes block-based silence, but its timeout assertion conflicts with the cut cap. |
| P2 | **Closed in plan** | T9 uses the sample-exact second fault; T9b separately tests an in-gap fault. §3, S1. |
| P3 | **Not closed** | UR-17’s distinction is adopted, but S12’s timeline conflicts and T20 does not itself model the device’s packet loop. §3, S10/S12. |
| P4 | **Not closed** | Reopen and open-order cases are present; distinct stream identity is conditional on unavailable per-stream spy behavior. T2b/T2c. |
| P5 | **Not closed** | Boundary classification is controlled, but production window-to-verdict wiring remains separable from that test. T5/T5b. |
| P6 | **Not closed** | Recorded values and mismatch cases are planned; S9’s actual recorded-value path is not pinned end to end. C4, T5/T17b. |
| P7 | **Closed in plan, with a reservation** | C8 selects a per-packet model and preserves ordering counters; its stated whole-request fallback would leave the original model mismatch, so do not silently treat that fallback as equivalent. |
| P8 | **Not closed** | Mixed S4 boundaries are specified, but T15b does not require evidence from a real FakeDevice Run. §5. |
| P9 | **Not closed** | Most items are added; T14, T22, timing-bound treatment and mutation wiring above need correction. §§3, 7. |
| P10 | **Not closed** | A1 schedules assertions whose implementation is in A3. §2. |

**Sub-steps.** A1 is **not green as written**. A2 cannot be certified green until A1’s staging is corrected and its parity/differential fixtures are implemented; its intended grouping is coherent. A3 likewise cannot be certified from the plan until the real-Run and S9 wiring tests above are specified. A4 is a plausible standalone green documentation/schema checkpoint, subject to its stated regeneration and `rules.py` checks. None was built or run.

The plan does not label a group of five items “could not close.” I interpret the five explicit conditional or deferred items as follows:

1. **Per-stream spy scaffolding:** add it; a report that scaffolding was needed does not test stream identity.
2. **Differential whole-request fallback:** prefer the selected per-packet model; if infeasible, record the remaining coverage gap rather than claim equivalence.
3. **T16 clock alignment:** control or observe both instants; use a one-sample tolerance only with a separate exact extraction test.
4. **Two-channel T19:** retain it if the existing layout supports it; otherwise document the inferred hardware limit and the missing behavioral test.
5. **KL-15’s long-block number:** leave it out pending the owner’s decision and the specified bench rerun; the median-derived 92 ms is not a bound on every trial.

Read-only review; no files edited and no builds or tests run.
---- review-a1-opus.md

# overflow_restart A1 — sub-step review (Opus, read-only)

Scope: `git diff 6d74c52f..0501fe73` (work/ovr). Own failure scenarios written first, from the diff and connected code; then compared with test-plan v3 §2 A1, §3, §6, §7, plan/recheck dispositions and a1-failfirst.txt.

Runs (CARGO_TARGET_DIR=…-review, CARGO_INCREMENTAL=0): `ezsdr-radio --test overflow_bound` 3/3; `ezsdr-radio-uhd --lib` 1014/1014; `ezsdr-radio-uhd --test fake` 1066/1066; `ezsdr-acceptance --test governance the_receive_wait` 1/1; `ezsdr-acceptance --test parity` 78/78; `rules.py --base 6d74c52f --renames a1-renames.txt`: 0 problems.

## Major

**M1. OVR-23 does not compile, so the ceiling conversion has no working mutation row.**
Anchor `+ i128::from(self.core.mcr) - 1)` (plan/maintenance/tools/mutations.json, OVR-23) on rx.rs:560
`let ns = ((left.max(0) * 1_000_000_000 + i128::from(self.core.mcr) - 1) / i128::from(self.core.mcr)).max(1_000_000);`
The anchor includes the `)` that closes the inner group, so the mutant is
`let ns = ((left.max(0) * 1_000_000_000 / i128::from(self.core.mcr)).max(1_000_000);`, with 5 `(` and 4 `)`.
Sequence: remote_mutate runs OVR-23 → rustc fails → `mutate.py` `verdict()` (mutate.py:191) returns `COMPILE ERROR`, not `killed`. The row fails at the gate, and a floor in `recv_timeout` (744 575 ticks handed at 184.32 MHz) has no working row, even though T22 would catch it.
Fix: anchor `+ i128::from(self.core.mcr) - 1` without the trailing `)`. It matches once in rx.rs (grep count 1), and the mutant `((left.max(0) * 1_000_000_000) / i128::from(self.core.mcr)).max(1_000_000)` compiles and is a floor. a1-failfirst.txt records failing-first test runs only, not row runs, so this would first show at the full-list run.

No other major found. I checked the production logic against every scenario I listed (below).

## Minor

**m1. S9's recorded-packet read went into production in A1 with no A1 test, and its new branch has no planned test at all.** s9bench.rs:622-625 reads the first `rx_recv` row's `packet_samples` and adds `Cell::Inconclusive(S9_NO_PACKET)` when that field is missing. None of the S9 rehearsals asserts `window_ns` (grep `window_ns` in fake.rs: none), and the default fake records packet 0. A wrong read is green in A1: for example a fixed 0, or the wrong row. T5c (A3) will pin the value. No planned test covers the `S9_NO_PACKET` branch. Moving the read into A1 is acceptable as a deviation (s9_span_ns needs a packet), but A3's brief should add one case: a trace with no `rx_recv` `packet_samples` gives `Inconclusive(S9_NO_PACKET)` and is never a verdict.

**m2. The `first_rx_block` fields appear only in the Changes row, not in the normative text.** design/18:1076 says "the `first_rx_block` row names the packet and block it used". No UR rule states `packet_samples` / `block_len` on that row (grep `first_rx_block` in design/: only line 495's kind list and the test tables). A3's tools will treat a missing field as Incomplete (T18c), so a producer obligation is needed. Add one clause, to UR-17 or to UR-34 next to the `rx_stall` row, in A1 or at the latest in A3.

**m3. T6 (`ur_34_the_stall_row_records_the_resume_row_after_the_sleep`, rx.rs:4413) cannot fail on "row before the sleep".** `resumed >= before` (rx.rs:4431) also holds for the pre-A1 order, because the manual root clock does not follow `host.sleep`. This matches plan Q6: OVR-11 is killed by T16 in A3. The test name still claims more than the test checks. Until A3 lands, the row's position after the sleep (rx.rs:261-262) is held by code reading alone. Keep OVR-11 and T16 on A3's must-land list.

**m4. T23 (governance.rs, `WAIT_SITES`) is a token heuristic.** It requires the call and forbids `* stream . clock . n` / `div_ceil`. A private formula built around the required call passes it, for example `x3xx::rx_span_ticks(..) + k` or `core.block_len as i64 * stream.config.ratio.num()` inside `quiet_span`. This is acceptable because T2, T21 and T5 pin the values by literal. Note only.

## Notes

- n1. The rustdoc of `rx_wait_ticks` (x3xx.rs:428-429) says "One definition for … the MockRadio profile", but the Mock calls it only from A2. This is true at step end.
- n2. B12 retargeted to `.max(1_000_000);` (phase7 mutations.json). It is unique only because the test at rx.rs:4481 has `.max(1_000_000) as u64;`, so it is fragile but valid (rules.py 0). T14's c + 4.5 ms and c + 6 ms points kill it.
- n3. The allowance and the cap are still converted from ns to ticks by each caller (rx.rs:555, s9bench.rs:137 on a 1 ns root). This matches the settled signature. The S9 1 ns root differs from the Module's 200 MHz root by under 5 ns, far inside the 2 ms margin.

## Own scenarios: what I checked and the result

- Wrong packet. Rx::new reads `rx_packet_samples(k)` after `rx_start_admitted` has opened the streamer (provider/mod.rs:800-819 → rx.rs:156). `begin` reads it after `owner_configure` (rx.rs:445 → 493), so a reopen is re-read. UhdDevice answers per stream from the open streamer's `spp`, 0 if none (uhd.rs:1030). Bundle maps by stream, like `rx_start` (bundle.rs:369). Packet 0 falls back to the block (x3xx.rs:432; T1 rows, OVR-04). T2b stream identity and the plain fake's 0 for an unopened stream check this end to end.
- Overflow and truncation. u128 product with ceiling division, then saturating to i64 (x3xx.rs:424-425). Spot checks: 98.04 kS/s (ratio 2040 on 200 MHz) 4 671 840 ticks; 200 MS/s (ratio 1) 601 996 ticks; 184.32 MHz, ratio 96: 744 576 ticks → 4 039 584 ns, ceiling (rx.rs:560; T22). The ns conversion works on values ≤ the cap in i128. The uhd-rx ratio is `Rational::new(clock.n, 1)` (rx.rs:100), equal to the old `clock.n` (an integer decimation on x3xx), so `quiet_span` is value-identical.
- Cut-pending wait. `wait.min(cut + span − now)`, `.max(0)`, ceiling, `.max(1 ms)`: always in [1 ms, w], and w ≤ 100 ms by the cap. If `now()` fails (i64::MIN, core.rs:986), the cut term is huge and the wait is w. Never 0, never negative, never > w. T14's seven points cover both sides of the minimum and of the floor.
- `quiet_span` stays block-based, through `rx_span_ticks` (rx.rs:846). T21 and OVR-17 kill a packet-based span. Fail-first shows T21 green on old code, as intended.
- Second private formula. None in production. control.rs:240 and mock profile.rs:145 are RM-25's call, `max(block, packet)`, a different quantity. Test-local spans (rx.rs:1112, 4776) are fixtures.
- Stall row. Written after `host.sleep` with `core.now()`, root ticks on the Authority's clock (rx.rs:259-262). No consumer reads it yet (grep `rx_stall`), so moving it breaks nothing.
- S9 span. The probe reads `packet_samples` from the same streamer at every `rx_recv` row (tests/common/probe_device.rs:641-650). The first row is the old stream's, which is the one whose wait matters. See m1 for the missing test.
- Fake and Mock untouched. profile.rs:145 is value-identical (1 996). The default fake reports packet 0, so its waits and restarts are unchanged. Acceptance never sets `rx_packet` (grep: only fake.rs, rx.rs, device.rs). Parity 78/78 green.
- Hardware expectations. `hw_s9_restart_booked_after_an_overflow`'s window now depends on the recorded packet. A1 rehearses it only through T5b's classifier half (s9bench.rs:1186-1206; both sides of 44 800 400 ns, through `s9_verdict`). The fake half (T5b fake, T5c) is A3's, as planned. No other `#[ignore]` test computes an expectation from w in A1 (grep `s9_span_ns`, "receive wait" in tests/).
- Thread timing (note 51). Every new rx.rs test runs on manual clocks with scripted hooks. No verdict depends on when a thread runs.
- Mutation rows. OVR-01..05, 16, 17, 21, 22, N108-01/01b/02, N108-110 and B12 each compile, and their named killers fail them; I traced each by hand against its literal. OVR-21 leaves a trailing comma inside `json!`, which compiles. OVR-23: see M1.
- Spec. The UR-17 text matches the code: w, the cut-pending minimum, ≥ 1 ms, rounded up, the booking-latency sentence removed, and the silence rule unchanged. The test-table rows match the tests. RM-17's text is deferred to A2, per plan P10. See m2 for the missing normative field.

## Against the plan (v3 §2 A1 and §3)

Present and observing what the plan says: T1, T1b, T1c, T2, T2b (both halves), T2c (both segment paths plus the row fields), T3 (stop in [cut + span, cut + span + w], per-turn waits computed from literals, turn bound 25), T5, T5b classifier half (A at window − 1, `Inconclusive(S9_NEAR_RESTART)` at window, strict `<`, s9bench.rs:323), T6 (reduced, see m3), T13, T14, T20, T21, T22 rx half, T23 (uhd-rx and S9 clauses), S12.
Extra: `rm_17_the_silence_span_is_the_block_through_the_same_arithmetic`, small and pure, which pins `rx_span_ticks` uncapped. Missing: none. T1 has no row with packet equal to the block; this is harmless, since the min/fallback rows decide every branch.

Deviations:
- T14 at c + 4 000 / c + 4 005 ns: correct. 4 001 ns is off the 5 ns grid. At c + 4 000 the "span = w" mutant gives 4 992 000 against the right 4 996 000; at c + 4 005 the cut term (4 995 995) is the smaller one.
- S12 re-timed to t0 = 14.988 ms, two packet cases in one loop: acceptable. The silence length is immaterial to what is asserted. The tail `lost` 14 988 and origin 94.524 ms are correct. N108-133 is still killed by the `rx_packet_modes()` assertion.
- T6 `resumed >=` only: acceptable per Q6. See m3.
- S9 recorded-packet read moved into A1: acceptable. See m1.
- N108-03 retired for OVR-02: equivalent. Dropping the allowance turns every T1 row red. The caller-level allowance (rx.rs:555) is still pinned by T2's literals.

Not checked: Python suites, the whole workspace, and remote mutation runs (rows traced by hand only, no mutant applied).

---- review-a1-terra.md

**Review: changes requested.** The receive-wait implementation follows the settled arithmetic, but the mutation gate has a broken row and S9’s changed hardware verdict lacks the required end-to-end boundary rehearsal.

**Major**

1. **OVR-23 does not compile its mutant.** Applying the row in mutations.json (`plan/maintenance/tools/mutations.json:37374`) removes a closing parenthesis along with the ceiling adjustment in rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:560`). Sequence: run OVR-23 → the mutated source has an unclosed delimiter → the named 184.32 MHz test never runs, so the row errors instead of demonstrating that it kills floor conversion. Preserve the parenthesis in the replacement.

2. **S9’s changed hardware verdict is not rehearsed through the new packet-to-window path.** Sequence: a run records packet size 1,000 at 1 MS/s → an erroneous S9 caller substitutes 1,996 → it computes a window 996 µs too short and can classify a booking as inconclusive that belongs in cell A. The production read is already present in s9bench.rs (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:622`), but the new boundary test injects the packet and window directly at line 1187 (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:1187`); the existing FakeDevice rehearsal (`crates/ezsdr-radio-uhd/tests/fake.rs:12352`) uses an unknown packet and does not assert the resulting window. A3 plans the missing rehearsal, but moving this hardware-test behavior into A1 also moves the §9 rehearsal requirement into A1. It can use the fake’s current G restart.

**Minor**

- The reopen test checks `recv_timeout()` for all three packet sizes but does not observe the actual `rx_recv` timeout on either side of a reopen, as P4’s disposition requested. See rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:4255`).
- The literal rate-grid table covers the low end and 100 MS/s, but not the requested 200 MS/s extreme. See overflow_bound.rs (`crates/ezsdr-radio/tests/overflow_bound.rs:22`).
- The `recv_timeout` comment says the handed duration is never shorter than `w`; that is false when a pending cut reduces the wait. See rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:548`).

**Notes**

- T14’s 4,000/4,005 ns points correctly straddle the boundary on the 5 ns root grid. S12’s retiming and two packet cases retain the planned sequence. T6’s limited resume assertion is consistent with deferring the ordering killer to T16 in A3. Replacing N108-03 with OVR-02 preserves the allowance mutation.
- I found no parity behavior change in this diff. All changed mutation anchors, and the remaining anchors in the affected production files, matched exactly once. `rules.py` passed with the requested base and renames; `git diff --check` passed.
- I did not run builds, tests, or mutation runs: the session filesystem is read-only. The failing-first record was inspected, but its results were not independently reproduced.
---- recheck-a1-terra.md

**Major**

- Q2’s boundary is still not tested through the production judge. If `s9_judge` passes a window one nanosecond too large to `s9_classify`, a booking exactly at the boundary can be classified A rather than inconclusive. The boundary test calls `s9_classify` directly, while the new judge test checks only a comfortably inside booking (s9bench.rs (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:1209`), judge test (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:1231`)). Pass both boundary stamps through `s9_judge` and the verdict path, as Q2 specifies.

**Minor**

- **R6 not closed:** the new producer statement is inside UR-34’s `*Test:*` material, after the test description, rather than a producer clause in normative rule text (design/18-uhd-radio.md (`design/18-uhd-radio.md:564`)).

**Disposition re-check**

- **R1 closed by inspection:** OVR-23 retains the closing parenthesis and produces floor conversion (mutations.json (`plan/maintenance/tools/mutations.json:37374`)).
- **R2 closed for its stated fix:** the run-path rehearsal checks the recorded packet’s window, and the judge test distinguishes a missing packet from recorded zero. The separate Q2 boundary gap remains above (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:12400`), s9bench.rs (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:1234`)).
- **R3 closed:** the spy checks the actual `rx_recv` timeout for all three streamers (rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:4261`)).
- **R4 closed:** the 200 MS/s literal is present (overflow_bound.rs (`crates/ezsdr-radio/tests/overflow_bound.rs:34`)).
- **R5 closed:** the comment accounts for the cut and floor (rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:548`)).
- **R7 closed:** the renamed test describes its observed ordering; T16 and OVR-11 remain assigned to A3 in the plan (rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:4420`), test-plan.md (`test-plan.md:99`)).

**Notes**

- **134.000 ms is correct for A1:** `w = 1,000 / 1 MS/s + 3 ms = 4 ms`; the S9 window is `140 − 4 − 2 = 134 ms`. Substituting 1,996 gives `140 − 4.996 − 2 = 133.004 ms` (s9bench.rs (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:128`)). The plan’s 138.000/137.004 ms assumes the later fake restart at `G + w = 144 ms`, not A1’s 140 ms (test-plan.md (`test-plan.md:133`)).
- `anchor.py` finds exactly one match for each of OVR-23/24/25. By inspection, their named assertions detect respectively 4,039,583 instead of 4,039,584 ns, 133.004 instead of 134 ms, and a missing-packet result other than `(0, S9_NO_PACKET)`. **Actual kills were not independently run** in this read-only session.
- `rules.py` with the requested base and renames reported zero problems; `git diff --check` passed.
---- review-a2-opus.md

# overflow_restart A2: sub-step review (Opus, read-only)

Scope: `git diff f4b3b438..c5f43402` (19 files). I wrote my own failure scenarios from the diff and the connected code first, then compared them with test-plan.md v3 (§2 A2, §3–§7, §10–§11), plan-dispositions.md, recheck-dispositions.md and a2-failfirst.txt.

What I ran, with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`:
- `cargo test -p ezsdr-mock-radio` (all binaries): green.
- `-p ezsdr-radio-uhd --lib -- device:: differential` (128 tests, `rm_26_the_timeline_against_uhd_rx` included): green.
- `--test fake ur_33`, then `ezsdr-acceptance --test parity vh_8` (28), `governance`, `v58` and `uhd`: all green.
- `rules.py --base 6d74c52f --renames a1-renames.txt`: 0 problems.

I ran no mutation rows.

## Scenarios I checked, with their outcome

- **Mock against fake.** Both take w from `x3xx::rx_wait_ticks`: the Mock through `Profile::rx_wait_ticks` (lib.rs:782-788), the fake from the handed `timeout` (device.rs:2100, 2140).
  - uhd-rx hands `ceil(w·1e9/R)` ns and the fake floors it back to ticks. That gives exactly w for any root R ≤ 1 GHz, so no tick is gained or lost.
  - On parity's shared 200 MHz root, both sides round to the sample grid from an on-lattice origin, so they agree.
  - A fractional ratio, where w is rounded up in ticks and the target again in samples, cannot happen on an `x3xx` Mock: rates are 200e6/D, giving a ratio of 5D on 1 GHz and D on 200 MHz. On `ideal`, w = 0.
  - Covered.
- **Wait for `ideal` and wrong waits.**
  - A nonzero w on `ideal`: T5i plus OVR-08.
  - A Mock using G alone: T7, T10 and OVR-07.
  - A fake adding a constant or the block instead of the handed wait: T8's 1, 5 and 100 ms and 1.0001 ms cases.
  - A second private formula: T23 rows in governance.rs:1155-1157.
  - The literals are derived from G + w, not copied from the output: T8's 28 200 000 / 28 200 200 / 88 200 000; T22's 26 549 376 = 276 556 × 96; T9b's 244 996 / 100 000; T10's 1 431 996.
- **Second overrun inside the gap** (T9b, Mock only) and **two channels** (T19 on both sides): present and red-first.
- **Parity.** The comparisons are still equalities: `assert_eq!(mock, uhd)` on (event_at, lost), and literal Mock fault rows.
  - Every `rx_fault_pair*` rig and s5 / discarded-restart set `rx_packet: Some(1_996)`. The rigs that stay at an unknown packet (s1, s2, s4, s6) have no overrun, so w does not enter them.
  - T10 and T11 fail on a constant-5 ms or block-based w (1 450 000 and 208 536). I found no range that a wrong model would also satisfy.
- **Differential harness.** The range check (`handed ≤ w`, `≥ min(w, 1 ms)`, `== w` unless a cut or stop exists anywhere in the run; differential.rs:502-510) is weaker than the plan, but it is backed by the oracle's exact block sequence, which uses G + w (differential.rs:639).
  - With packet 0, `quiet_span` ≥ w. So `cut + span - now < w` only once the cut is already past, and the earlier restart cannot be seen. A smaller wait where the restart can be seen would turn the block comparison red.
  - I accept the deviation.

## Major

**M1. B01 was retired on a false premise. The cut bound of the receive wait now has no mutation row.**

test-plan.md §11 (last line) says B01's mutant "is OVR-05's program". It is not: the two mutants remove opposite operands of the same `min`, in `recv_timeout` (crates/ezsdr-radio-uhd/src/provider/rx.rs:556-559):

```rust
let left = match chain.cut() {
    Some(cut) => wait.min(i128::from(cut) + i128::from(quiet_span(&self.core, stream)) - i128::from(self.core.now())),
    None => wait,
};
```

- **OVR-05** (`Some(cut) => wait.min(` → `Some(cut) => (`) removes w. The wait grows past w when the cut is far ahead.
- **B01** (plan/phase7/tools/mutations.json, removed in this diff) removed the cut term. The wait ignores a pending cut.

Counterexample. Default rig, w = 5 ms (packet unknown, block 2 000):
1. A stream is silent past its cut.
2. Its reader calls at `now ≥ cut + quiet_span`.
3. Correct code hands 1 ms (the floor).
4. The OVR-05 mutant hands `max(1 ms, cut + span - now)` = 1 ms. It survives this case, so it is not the same program.
5. The B01-type mutant (`Some(_) => wait`) hands 5 ms. The stop record and the switch to the successor come later (UR-17, UR-25; §11 F2 of the phase 7 record).

Today `ur_25_a_stream_silent_before_e1_switches_before_e2` (rx.rs:3954, `min_recv_timeout() == 1 ms`) and `ur_17_a_wait_before_a_cut_is_the_lesser_of_one_wait_and_the_time_to_its_span` observe this. But no row in any list mutates the cut operand. I searched every `mutations.json` for anchors on `Some(cut)`, `quiet_span(&self.core, stream)` and the `rx_recv(` call line: only OVR-05 and P269 (lock scope) match.

B01 already failed with COMPILE ERROR at A1, because `RECV_TIMEOUT` is gone (mutate-a1.log:4114). Its anchor needed moving, not its retirement.

Fix: retarget instead of retiring.
- `old`: `Some(cut) => wait.min(i128::from(cut) + i128::from(quiet_span(&self.core, stream)) - i128::from(self.core.now())),`
- `new`: `Some(_) => wait,`
- filter: `ur_25_a_stream_silent_before_e1_switches_before_e2`, or `ur_17_a_wait_before_a_cut_is_the_lesser_…`
- Then correct the §11 disposition line.

This is a gap in the gate, not a defect in behaviour. No mechanism label is needed (a missing row).

## Minor

**m1. T12 asserts less than the plan, its comment and spec 18's row say.**
- What it asserts: `device.min_recv_timeout() == 4 996 000 ns` (crates/ezsdr-radio-uhd/tests/fake.rs:8342). That is a lower bound only.
- What the claims say:
  - the comment: "no call is handed less or more than one packet plus the allowance";
  - the plan: "every no-cut timeout is 4 996 000 ns";
  - design/18-uhd-radio.md §6 row: "no call is handed other than 4 996 000 ns".
- What survives: a wait that is larger on calls other than the overflow-finding one passes T12. T2 and T3 catch it at unit level, so the coverage holds, but the deviation is not listed in §11.
- Fix: reword the comment and the spec row ("no call is handed less, and the overflow call is handed exactly w, seen in the restart"), or add a max/log accessor. The wording is the cheaper fix.

**m2. Two stale literals in a row this step edited** (design/09-mock-radio.md:320, the `mr_21_overrun_shape` / `mr_37_pending_reports_…` row).
- It still ends "overruns at 1 ms and 282 ms around three discarded blocks … fault rows `140 000` and `1 000`".
- Neither test has a 282 ms case. `mr_37_pending_reports_keep_the_first_sample_the_causes_and_the_gaps` now asserts rows `143 996`/`2 000` and `144 996`/`2 000`, from `gap_samples()` (mock_radio.rs:2932-2934).
- The clause was already stale before A2, but the edit updated its neighbours and left 140 000, which now contradicts MR-21.
- Fix: correct or remove the clause.

**m3. Stale comments in `mr_37_pending_reports_…`** (mock_radio.rs:2926-2931).
- They derive the numbers from "G" (139 000, 141 000, 143 000, 144 000…). With `gap_samples()` = G + w, every figure is now 4 996 off.
- The assertions are right. The comment would mislead the next person who re-derives the expectations.

**m4. MR-3's new row names `rx_packet_samples`** (design/09-mock-radio.md:57).
- That is the UHD `Device` method. The Mock has no such value; it passes the constant `x3xx::RX_PACKET_SAMPLES` (1 996) over its own `BLOCK_LEN` (profile.rs:154).
- Suggested text: "the shorter of the Mock's block and the X300's packet (`x3xx::RX_PACKET_SAMPLES`, 1 996)".

## Notes

- **n1. Duplication in the Mock's overrun branch** (lib.rs:780-786). It fetches `clocks`/`root` twice and converts `gap` with its own `ns_to_v` call. The `ticks` closure defined just after could convert G too (`ticks(gap_ns)?`), so the three conversions would share one error path.
- **n2. `differential.rs` `wait()` hardcodes the ratio** `Rational::new(200, 1)` (differential.rs:47-50) instead of reading `terms(block).stream.config.ratio`. It is correct today (the rig is fixed at 1 MS/s, `rate_of`), but it is a second copy of the rig's rate.
- **n3. RM-17 runs ahead of A3.**
  - It says "Every Provider and tool takes `w` from that function" (design/07-radio-model.md RM-17). At this commit, S4's bound and the record still do not (that wiring is A3), and KL-15, Vision §13 and the `TimingEnvelope` doc are A4.
  - This is fine while the sub-steps squash into one landing commit.
  - KNOWN_LIMITATIONS rule: the Mock now loses 144 996 samples, where KL-15 says G. KL-15 must be in the landing commit.
- **n4. The s5 and discarded-restart horizon is narrow.** The 150.990 ms point (parity.rs:1519, 1690) sits in a 12 µs window between the UHD side's second block end (150.984 ms) and the Mock's third (150.996 ms). It is derived and deterministic on the manual clock, but a later change to the fake's packet latency would move it. The comment says why, which is enough.
- **n5. OVR-07's mutant leaves `wait` unused.** That is a warning, not an error: I found no `-D warnings` in the mutant build path. It compiles. I did not run it.
- **n6. Accepted deviations.**
  - T19's Mock side, in mock_layout.rs with `mixed()`.
  - The parity second faults at the 144 996 µs restart sample (correct: the scripted fake's second fault fires at its restart cursor).
  - T10's UHD block of 20 000 (w is still one packet).
  - Only s5 carrying `rx_packet` in the full-block-link table.
  - A2's red-first record matches its claims: T5i, S12's per-packet test and rm_26's wait check pass on unchanged code, as guards.

## Scope against the plan

Every A2 test in §2 is present: T4, T5i, T7–T12, T19 (both sides), T22's fake half, S12's per-packet test, S13/C8, T23's Mock clause, and the helper and literal updates. Nothing extra beyond T8's 1.0001 ms case and the 100 ms change to `overrun_case`, both derived.

Rows: OVR-07, 08, 09, 10 and 18 are new; N108-11/12/15 are retargeted and still anchor (rules.py green). B01 is the one wrong disposition (M1).

---- review-a2-terra.md

**Verdict: changes requested.** I found one major mutation-coverage regression and two test/specification issues.

**Major**

- **B01 was retired as a duplicate of a different failure.** With a silent stream at its cut, `w = 5 ms`, and the quiet boundary already reached, the receive call must be handed `1 ms`. A regression that ignores the cut and always hands `w` instead hands `5 ms`, delaying the stop and potentially the successor. The existing end-to-end test observes that distinction at rx.rs (`crates/ezsdr-radio-uhd/src/provider/rx.rs:3949`). B01 exercised an unbounded receive call at the device boundary; OVR-05 (`plan/maintenance/tools/mutations.json:37324`) removes the *other* side of `min`, allowing a wait longer than `w` when the cut is far away. It does not replace B01. Restore or retarget a row that ignores the pending cut and retain a device-path killer.

**Minor**

- T12 (`crates/ezsdr-radio-uhd/tests/fake.rs:8342`) claims every call received exactly `4.996 ms`, but `min_recv_timeout()` observes only the shortest call. The restart assertion pins the overflow-finding call, but a later call with an excessive timeout can pass. The plan calls for checking every no-cut call; record and assert those timeouts, or narrow the claim and document the coverage reduction.

- RM-17 (`design/07-radio-model.md:190`) says UHD hands `w` to the call that reads the report, and its test line says each such call receives `w`. With a pending cut, recv_timeout (`crates/ezsdr-radio-uhd/src/provider/rx.rs:556`) can hand a shorter wait. The differential check likewise accepts a range whenever *any* cut or stop exists in the run, even if none is pending at that call (differential.rs (`crates/ezsdr-radio-uhd/src/provider/rx/differential.rs:502`)). Correct the normative and test descriptions; retain enough call-time cut information to check the planned minimum precisely.

**Notes**

- The reviewed model paths use the shared wait function, and the parity tests check exact loss values. The two-channel Mock test uses the existing layout harness; the 10 MS/s and long-block parity cases retain meaningful comparisons. The shifted second fault and the `150.990 ms` horizon are consistent with the stated packet and block timing.
- The planned A2 cases are present, including the separate second overrun inside the Mock gap, ideal profile, 184.32 MHz fake, and per-packet device test. T12 and the differential assertion have the observation limits above. The fail-first record identifies tests that were guards rather than initially red.
- `rules.py --base 6d74c52f --renames …/a1-renames.txt` passed with zero problems. I did not run builds, tests, or mutation rows; their reported results were inspected in the supplied record. The working tree remained untouched.
---- recheck-a2-terra.md

**No new major or minor findings.** S1 remains **cannot tell** because I could not compile or run the mutant in this read-only environment.

- **S1 — cannot tell.** B01’s anchor (`plan/phase7/tools/mutations.json:961`) matches exactly once through `anchor.py`. The replacement is type-consistent by inspection, but compilation and the mutation run remain unverified. The test observes the intended difference: at the 10 ms cut, both versions return 5 ms; at 15 ms, the cut plus the 5 ms quiet span leaves zero, so the correct code floors to 1 ms while the mutant returns 5 ms. The first assertion at that point fails for the mutant, before the device-path assertion. Code (`crates/ezsdr-radio-uhd/src/provider/rx.rs:551`), test (`crates/ezsdr-radio-uhd/src/provider/rx.rs:3924`).
- **S2 — closed.** The fake records both extremes, and T12 requires both to equal 4.996 ms; its overflow assertion also ensures a receive occurred. Recorder (`crates/ezsdr-radio-uhd/src/device.rs:2057`), test (`crates/ezsdr-radio-uhd/tests/fake.rs:8341`).
- **S3 — closed.** RM-17 allows a shorter pending-cut wait, and the differential test explicitly documents that it cannot identify the cut pending at each call. RM-17 (`design/07-radio-model.md:190`), harness (`crates/ezsdr-radio-uhd/src/provider/rx/differential.rs:502`).
- **S4 — closed.** The design row now describes the two tested fault orders and their device losses. Design (`design/09-mock-radio.md:320`), test (`crates/ezsdr-mock-radio/tests/mock_radio.rs:2932`).
- **S5 — closed.** The comments now derive the figures from `G + w` and agree with the assertions. Test (`crates/ezsdr-mock-radio/tests/mock_radio.rs:2923`).
- **S6 — closed.** MR-3 names the Mock block and X300 packet constant. Design (`design/09-mock-radio.md:57`).
- **S7 — closed.** The merged closure uses the same clock, root, conversion and error mapping as before; `f + gap + wait` and sample-grid rounding are unchanged, so the restart instant is unchanged. Mock (`crates/ezsdr-mock-radio/src/lib.rs:779`).

**Note:** `rules.py` passed with zero problems using the requested base and renames file. I did not build or run tests or mutation rows; the available A2 mutation log had no result for the restored B01.
---- review-a3-opus.md

# overflow_restart A3 review (Opus, read-only), `cb06d0fb..1b6318a5`

## What I ran
- `cargo test -p ezsdr-radio-uhd --test fake` with the filters `overflow s4_ s9_ s4bench companion` plus the S9/S4 fake rehearsals: 39 + 70 passed (review target dir, `/tmp`).
- The exact-value fake tests (T16, T15b, T15c, T5b fake half, T5c, `s4bench_s4_runs_*`), 6 copies of the test binary at once at 16 threads each on a 16-core host: 6/6 green. The manual-clock equality in T16/T15b held under that load.
- `governance::the_receive_wait_has_one_definition` green; `rules.py --base 6d74c52f --renames a1-renames.txt`: 0 problems; `cargo fmt --all --check` clean; no build warnings.
- No mutation row was run (I did not run mutate.py, as the prompt says). §12 says the A3 rows were not run either.

## My failure scenarios first, and how the diff answers each
1. **w from a constant, or from another stream's row.** `wait_ns` (measurement.rs:2589), `s4_bound_ns` (s4bench.rs:725) and `s9_judge` all call `receive_wait_ns` with the recorded packet. The mismatch cases at packet 1 000 kill a constant: T15b, T17b and T5c, rows OVR-20a/b and OVR-24. `stall_rows` takes the first row of each kind, and neither row names a stream (note N1).
2. **A missing row is replaced by a default; a recorded 0 is confused with a missing row.** `valid` needs `resumed`, `packet_samples` and `block_len` (measurement.rs:2733-2735). `as_u64` keeps a recorded 0 and turns a missing field or `null` into None. T18c separates all five cases and checks the record boundary. Rows OVR-12, OVR-27 and OVR-28 are killed by asserts that I traced by hand.
3. **w subtracted twice or not at all; measuring from the first sample.** The record subtracts w once (`summarize_overflow_gaps`), and S4 adds w once (to G). `model::compare` compares against G alone, so the two sides are like against like. The first-sample path is deleted. T15 rules out "one w for every cell" both ways (w at 1 MS/s for every cell lets 143 199 601 pass; w at 10 MS/s for every cell flags 144 996 000).
4. **S4 judges every cell by one bound; off-by-one.** `s4_tightest` takes the smallest of bound − restart over each trial's own bound, and `above` is strict (`>`). T17 books exact and +1 ns at three rates, plus the mixed case (144.5 ms passes at 1 MS/s and fails at 10 MS/s). S4B-04 was retargeted.
5. **The two callers diverge.** Both call `extract_overflow_trial(.., &timing_rows(&manifest))`. OVR-29 and OVR-30 each have a killer that goes through its caller (I checked that `s4_overflow_manifest_*` calls `overflow_trial`).
6. **A hardware expectation moved without a fake rehearsal.** `hw_measurements_record` is rehearsed by T15b on both sides through a completed fake Run (resume moved ±1 sample). `hw_s4_overflow_gap` is covered by T16 (exact G + w from a real Run, then the D5 line at the bound and 1 µs above, by editing `restart_ns`) and by T17/T17b. `hw_s9_*` keeps 50 ms and has a fake window rehearsal (T5b fake half, T5c). See m1 for the one planned rehearsal that is missing.
7. **The renamed key `reader_resume_sample`.** `grep -rn 'estimated_reader_resume_sample\|reader_resume_sample'` over the crates, python and the tools finds no reader of the old key. It appears only in the old record JSON in `bench/2026-11-30-records/…measurement.json`, which nothing parses. No breakage.
8. **The runbook or the spec text is false.** `design/18-uhd-radio.md:579-581` and `bench.md` §4 match the code. bench.md has one gap (m3).

## Major
None.

## Minor
- **m1 — a planned real-Run case is missing and not listed as a deviation.** Plan §3 T17 and §5 (the `hw_s4_overflow_gap` row) ask for "a fake `s4_run` at block 500 [that] yields exactly 143.5 ms and reads 'at or below' (one microsecond more reads 'above', proving the effective block length reaches the verdict)". It is not there, and §12 does not list it. T16 runs at block 65 536 with packet 1 996, where the block drops out of w, so no Run reaches the verdict with the block deciding w. Each piece is still covered:
  - T16 asserts that the recorded `block_len` is 65 536.
  - T17 books the 500-sample block synthetically (`s4_with(.., Some(500))`).
  - T18c's packet-0 case books the block's 5 ms through `wait_ns`.

  I found no mutant that survives. Either add the block-500 fake Run (one `with_block_len(.., 500)` and `rx_packet: Some(1_996)` around the existing T16 shape), or record the omission as a deviation with the reason.
- **m2 — a false comment.** fake.rs:13167 (T16's doc) says "the first-sample estimate about 90 ms less at this block". a3-failfirst.txt measured that estimate on A2 as 274 336 000 ns against 144 996 000, which is 129 ms *more*. T18's comment (measurement.rs:4493, "off by about that much at 65 536", meaning one block) also understates it. Fix both from the recorded numbers.
- **m3 — bench.md §4 (line 1513) leaves out one Incomplete cause.** Its list of causes is "no gap by the deadline / not exactly one overrun / gap and report disagree". It does not say that a Run without the `rx_stall` row is now Incomplete. Line 1510 covers only a missing packet or block. Add the row, so that a bench operator reading an Incomplete cell has the reason.
- **m4 — completeness and the bound are held in two places (AGENTS §9 Maintainability 2).**
  - `S4Trial::complete()` and `overflow_trial_complete` check only class and `restart_ns`.
  - The bound's inputs (packet, block) are required only inside `extract_overflow_trial`.

  A complete trial without a bound is dropped silently from `s4_tightest` (`filter_map`, s4bench.rs:781). `summarize_overflow_gaps` uses `wait_ns(..).unwrap_or_default()` (measurement.rs:2805), which gives w = 0. Today extraction rules this out. But a future caller that builds an `S4Trial` without the fields would have its worst trial left out of the D5 verdict. Sequence: cells = [(1 MS/s, [trial restart 150 ms with packet None, trial 100 ms with packet 1 996])] → the line reads "at or below". Cheap fix: make `S4Trial::complete` (or `s4_tightest`) treat a missing bound as incomplete.

## Notes
- **N1.** The `first_rx_block` and `rx_stall` rows carry no stream index (`rx.rs:262`, `rx.rs:816`; `"index"` there is the block's first sample). `stall_rows` takes the first row of each kind. That is correct for today's one-RX overflow Runs. A multi-RX overflow Run would mix streams, so a stream field would be needed first.
- **N2.** `core.now()` returns `i64::MIN` when a time read fails (core.rs:986), and the row records that as `resumed`. The ns conversion then overflows, so the trial ends with no estimate (not complete, Unmeasured), with a conversion-overflow reason rather than "no resume". This is safe, only the reason misleads.
- **N3.** T18c's "through both callers" is met by a direct extraction (T15c drops the row from a real companion Run's rows) plus the OVR-29/30 wiring killers. That is equivalent, but §12 does not say so.
- **N4.** The §12 deviations I accept as stated:
  - T15b and T15c are in `measurement.rs` (they need the private extraction).
  - T16 has no `resumed == time_now` assert. The exact 144 996 000 carries the claim and kills OVR-11: a row written before the sleep would shift the result by 300 ms.
  - `S9_NO_PACKET` is covered by A1's unit test.
  - The key is renamed.
  - The D5 line prints ns.
  - The dated runbooks are left alone.
- **N5.** The A3 rows (OVR-11/12/13/14/19/20a/20b/27–30 and the retargeted P795/P796/P801, S4B-04, N108-60/110, N128-84, OVR-24) all anchor once (rules.py). I traced each one's killer assert by hand. None compile-fails beyond unused-variable warnings, and the mutant builds do not deny warnings. They still have to be run through `remote_mutate.py`.

I did not check: mutation rows (not run), the Python suites, the A4 documents, or the parity and differential suites (A2's).

---- review-a3-terra.md

**Review result: no major findings.** Two minor gaps remain against the accepted test plan.

- **Minor — the planned 500-sample FakeDevice rehearsal is missing.** T17 calls for `s4_run` with a 500-sample block, checking the recorded block through the D5 verdict at 143.5 ms and one microsecond above it. The 500-sample case is synthetic in s4bench.rs (`crates/ezsdr-radio-uhd/tests/common/s4bench.rs:1110`); the end-to-end rehearsal uses 65,536 samples in fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:13171`). The latter checks the recorded block and both verdict sides, but does not exercise a block shorter than the packet through the full Run.

- **Minor — T18c’s missing-field cases do not pass through both callers as planned.** measurement.rs (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:4508`) checks missing resume, packet and block directly through extraction; the companion test also removes the resume row after a real Run. Both callers are exercised with complete evidence, but neither caller is tested with each field missing. This leaves their missing-evidence wiring less directly checked than specified.

The remaining A3 cases are present: T15, T15b/c, T16, T17b, T18/b, T5b/c and T23 cover the recorded packet, resume conversion, per-trial bound, record subtraction, S9 window and delegation. The record rehearsals use completed FakeDevice Manifests and test the boundary; the S9 classifier tests both sides with controlled stamps. The extra direct extraction cases distinguish packet `0` from a missing packet.

The stated deviations are consistent with the code and fail-first record: T15b/c live in the measurement test module; T16 asserts the exact restart rather than comparing an unavailable probe device-time stamp; the missing-packet S9 case is tested at the judge; and T5c was already green on A2 because A1 had wired the packet into that calculation. The D5 output reports the tightest cell at nanosecond precision. The dated past runbooks remain untouched. The active S4 runbook and UR-34 describe the new calculation, although the runbook’s list of incomplete-trial causes should also name missing timing fields.

I found no repository reader of `estimated_reader_resume_sample`; older checked-in measurement records retain that key, while new observations use `reader_resume_sample`. The reviewed overflow Runs construct one RX stream, so the unfiltered first timing row is attributable in their current scope.

`rules.py` passed against `6d74c52f` with the supplied renames file. All 20 identified new or retargeted A3 mutation anchors matched once. I did not run mutation rows or build/tests, so their compile and kill outcomes remain unverified. The working tree remained clean.
---- sol-code.md

**Hold the landing.** The shared `G + w` calculation is wired through the Module, MockRadio and bench tools. Three cases still undermine the restart verdict or the receive timing contract.

## Major

1. **S4 and the measurement record can pass a restart above `G + w`.** At 1 MS/s on a 200 MHz root, record the resume one tick after sample `k`, then publish the restart at sample `k + 144,997`. The elapsed time is **144,996,995 ns**. The extractor rounds the resume up to `k + 1` and reports **144,996,000 ns**, exactly the bound. S4 prints “at or below” and the record reports a `Measured` G of exactly 140 ms. Compute elapsed time from the recorded root tick to the gap end, with a single rounding at the end. T18 currently asserts the rounding that hides this case, while T15b and T16 only move the boundary by whole samples. Extraction (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2604`) · S4 verdict (`crates/ezsdr-radio-uhd/tests/common/s4bench.rs:739`) · Record value (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2804`) · UR-34 (`design/18-uhd-radio.md:579`)

2. **S9 can classify a stop after the hardware restarted as cell A.** UHD can request the restart while filling a multi-packet receive, return the partial samples, and cache the overflow metadata for the next `recv`. For a 10 MS/s counterexample, let the radio handle the request at 0 ms and schedule its restart for 50 ms. Let the cached overflow surface in a call beginning at 8 ms. Complete the booking at 52.8002 ms and the stop pair at 54 ms, with no restarted samples yet returned to the host. S9 accepts A because its new booking deadline is 52.8004 ms and its stop deadline is 56 ms. A late successor then produces a cell-A failure on a trial that should be inconclusive. The UHD path is source-verified. The timing sequence is a counterexample, and the archived H4 failures do not establish that it occurred there. T5b/T5c miss the partial-samples-then-cached-overflow sequence. Use the earliest call that could have requested the restart, or make the trial inconclusive when the trace cannot establish it. S9 classifier (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:311`) · S9 verdict (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:449`) · [UHD metadata cache](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/include/uhdlib/transport/rx_streamer_impl.hpp#L139) · [UHD restart request](https://raw.githubusercontent.com/EttusResearch/uhd/refs/tags/v4.10.0.0/host/lib/rfnoc/rfnoc_rx_streamer.cpp#L166) · [UHD 50 ms timer](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/rfnoc/radio_control_impl.cpp#L100)

3. **UR-17 promises a whole-call deadline that UHD’s one-packet mode cannot guarantee.** At the bottom of the 200 MHz grid, use two channels, block 2,000 and packet 1,996. After an overrun report, start a one-packet receive and book `Stop` and `start_rx` 1 ms into it. UHD can spend 22 ms waiting for channel 0 and a fresh 23 ms waiting for the missing channel 1. The RX owner is still in `recv` at the successor’s planned 34.4 ms origin, so it can issue the stop late and miss the start. UHD’s per-channel waits are source-verified. The sequence is inferred, and KL-15 already flags the unmodelled second-channel wait. P3 removed the general whole-call promise, but UR-17 retains it for one-packet mode. S12 and T19 do not exercise staggered channel delivery. Correct that guarantee and cover this sequence without changing `w` or the block-based silence rule. UR-17 (`design/18-uhd-radio.md:330`) · UR-25 (`design/18-uhd-radio.md:419`) · RX owner (`crates/ezsdr-radio-uhd/src/provider/rx.rs:273`) · [UHD channel alignment](https://raw.githubusercontent.com/EttusResearch/uhd/refs/tags/v4.10.0.0/host/lib/include/uhdlib/transport/get_aligned_buffs.hpp#L46)

## Minor

4. **The fake’s new wait can push a representable restart past `i64::MAX`.** On a manual 200 MHz fake at 1 MS/s, set the clock and stream start to `i64::MAX − 28,500,000`, inject an overflow and call `rx_recv` with a 5 ms wait. G alone left 500,000 ticks of room. G plus the wait exceeds the limit by 500,000 ticks, so the new code panics with overflow checks or wraps to a negative timestamp without them. The reader-behind branch has the same unchecked addition. T8 and T22 miss this boundary. Compute and validate the restart and head before changing stream state. Scripted restart (`crates/ezsdr-radio-uhd/src/device.rs:2106`) · Reader-behind restart (`crates/ezsdr-radio-uhd/src/device.rs:2147`)

5. **S9’s stop-pair check accepts one successful stop.** The classifier uses the last matching stop row regardless of count. Remove the second stop from an otherwise valid A trace and it still classifies A. T5b’s fake rehearsal checks A but does not arm `RestartOvertakesStop`, so it cannot establish the two-stop premise it claims. Require both stops and test a trace with only one. Classifier (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:318`) · T5b rehearsal (`crates/ezsdr-radio-uhd/tests/fake.rs:12428`)

6. **Historical records still enter the comparator as measurements of G.** The checked-in 73.542 ms row is the old restart-after-resume estimate. The acceptance test feeds it into the same comparison as new rows whose value subtracts `w`. The present 140 ms setting passes either way, but a future calibration can treat an old estimate as a measured lower bound for G. Preserve the historical observation and exclude its overflow row from current G comparisons until it is remeasured. Archived row (`crates/ezsdr-radio/measurements/2026-11-30-347D541-a-ubx.json:1396`) · Acceptance comparison (`crates/ezsdr-acceptance/tests/measurements.rs:24`) · Current value calculation (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2804`)

7. **Several descriptions still give the old meaning.** UR-18 calls G the full bound and ties the timer to delivery of the overflow report, which can follow the restart request. `FakeFault::Overflow` still documents a G-only skip. The December 2 README correction says the old estimate started at the first sample *after the gap*. It used the capture’s first sample plus both the configured pre-stall delay and stall duration. The schema and Vision §13 have the new G wording. UR-18 (`design/18-uhd-radio.md:348`) · Fake fault (`crates/ezsdr-radio-uhd/src/device.rs:284`) · Bench correction (`bench/2026-12-02-4b/README.md:13`)

## Notes

- The December 2 raw S4 decisions confirm that **158.857 ms** was the maximum from the old estimator. That run cannot validate the corrected long-block bound. The source also leaves backlog drain and asynchronous notice latency outside any single receive wait. Keep G provisional until the corrected bench run, as KL-15 specifies. Bench decisions (`bench/2026-12-02-4b/results/decisions.tsv:14`) · KL-15 (`KNOWN_LIMITATIONS.md:251`) · [UHD overflow handling](https://raw.githubusercontent.com/EttusResearch/uhd/refs/tags/v4.10.0.0/host/lib/include/uhdlib/transport/rx_streamer_zero_copy.hpp#L194)
- The configured `w` has one arithmetic definition. The FakeDevice adds the wait it receives, as intended. The 184.32 MHz checks cover arithmetic and the fake in isolation. The normal UHD Provider admits a 200 MHz master clock. Shared calculation (`crates/ezsdr-radio/src/x3xx.rs:431`) · Provider admission (`crates/ezsdr-radio-uhd/src/provider/mod.rs:310`)

`rules.py` reported **0 problems** with the requested rename map, and `git diff --check` passed. This was a read-only review. I ran no Rust tests, mutations or hardware trials.
---- recheck-sol-opus.md

# overflow_restart — re-check of the Sol fix round (92ebbca6..f2b66e0a), Opus, read-only

Ran: `rules.py --base 6d74c52f --renames a1-renames.txt` → 0 problems. On the review target: `cargo test -p ezsdr-radio-uhd --test fake -- restart_after_resume s9_ overflow` 71/71, `--lib ur_33_an_overflow_restart` 1/1, `-p ezsdr-acceptance --test measurements` 4/4. mutate-solfix.log: 23/23 killed (OVR-32..38 included). UHD 4.10.0.0 sources fetched read-only (rx_streamer_impl.hpp, rx_streamer_zero_copy.hpp, get_aligned_buffs.hpp, rfnoc_rx_streamer.cpp, radio_control_impl.cpp).

## Own scenarios first (written before reading sol-code.md), and what happened to each
- S1 elapsed time at a boundary (resume on a sample's tick, one tick before or after; gap end == resume; gap end one tick before resume): pinned at measurement.rs:4515-4528 and correct. `difference` (measurement.rs:2620) is (gap-end root tick − resume) × den; ns = difference·1e9 / (rate_hz·num), rounded up once (:2626). I checked the algebra: correct when rate_hz·num/den is the root rate.
- S2 non-integer ratio: 3 Hz on a 1 GHz root is pinned (:4496-4499). 98.04 kS/s and 184.32 MHz cannot reach this function: `rate_hz` is an integer, and `clock_rate_matches` (:2532) requires the clock's nominal rate to equal it exactly, so such a trial is never complete. No wrong number, only no number.
- S3 resume before the first block (resumed < origin): the resume sample is negative, `difference` is positive and the time is correct. Pinned for −1 (:4510).
- S4 i128 overflow: `(resumed − origin) * den` (:2615) and `difference as u128 * 1e9` (:2626) are now unchecked. The old code used `checked_mul` and returned a reason. This would need a den near 2^62, which is unrealistic. Note.
- S5 S9 wrongly A: UHD source check. The overrun handler runs inside `recv` (rx_streamer_zero_copy.hpp: `_get_aligned_buffs` → `_handle_overrun()` → `rfnoc_rx_streamer::_handle_overrun` posts `RX_RESTART_REQ`; radio_control_impl.cpp:105-123 arms now + 50 ms). The multi-packet loop caches the error and returns partial samples (rx_streamer_impl.hpp:176-188). So the restart is requested either in the result call or in a predecessor that returned fewer samples than it asked for. A full predecessor cannot have requested it, because the loop breaks only on an error. Dating from the predecessor's `before` is conservative. I found no wrong-A path.
- S6 S9 INCONCLUSIVE everywhere: no. The hardware probe writes `request_samples` on every rx_recv row (probe_device.rs:649). The partial predecessor is the backlog's last, already buffered call, so its start is close to the result's start, and the window shrinks only by that call's copy time.
- S7 the fake changes state before it fails: the stream state is untouched (device.rs:2114-2119, :2161-2163). Earlier faults in the same loop pass (Jump/Repeat, device.rs:2112, 2136) keep `fired = true` while their effect on the local `next` is dropped. That needs a Jump at the same instant near i64::MAX. Note.
- S8 old-estimate key: all three checked-in records carry commit 2a1e3d78…, so all are covered. `compare` does not read the commit, so the test's "another commit" leg is exact. A record from a commit between 2a1e3d78 and the fix (e.g. 2026-12-02's ba1af1d7) would be compared as G. place_measurement.py:134 does flag the changed DEFINES, but `--reviewed` lets it through. Note.
- S9 spec format: rules.py passes. See the minors.

## V1–V7
- V1 closed: measurement.rs:2615-2627. Failing-first test at :4515 (144 996 995 ns > G + w); T18 corrected at :4496-4499; row OVR-32 killed.
- V2 closed: s9bench.rs:323-333 and :360; tests at :1233 and :1253; OVR-35/36 killed. Source VERIFIED as described in S5. The timing remains INFERRED, as the text says.
- V3 closed as text, with one correction (minor 1 below). Leaving out a fake test is acceptable: the fake delivers every channel of a packet together, so a staggered-channel test would test only a new fake feature, not the Module. The Module has no code path that depends on the dropped whole-call promise. UR-25 (design/18:420) now states the late start as INFERRED, and the user-visible part is in the KL-15 draft, which is the owner's call.
- V4 closed: device.rs:551 `overflow_restart` is checked and returns before any stream change in both branches; test at :3260; OVR-33/34 killed.
- V5 closed: s9bench.rs:351, test at :1265, OVR-37 killed. The fake rehearsal (fake.rs:12432) still reaches A. That shows the Module issues the second stop (`rx_stop_overrun_clear`) without `RestartOvertakesStop`, and the doc comment now says so accurately.
- V6 closed: measurements.rs:16-33, test at :129, OVR-38 killed. The residual is in S8.
- V7 closed: device.rs:284 doc, design/18 UR-18 (the G wording), bench/2026-12-02-4b/README.md and bench-results.md:550 wording.

## Findings
Major: none.

Minor
1. "Up to c waits" is not an upper bound in UHD's source, yet UR-17 labels it VERIFIED (design/18:331). get_aligned_buffs.hpp:100-127 releases the other channels' packets when a later tsf arrives and fetches again, each fetch with a fresh `timeout_ms`, for up to ALIGNMENT_FAILURE_THRESHOLD = 1000 iterations. Counterexample: two channels; ch0's packet arrives; ch1's next packet has a later tsf (one ch1 packet lost); ch0 is released and waits a fresh timeout; result: more than c waits in one call. Fix the text: "at least one wait per channel, and more while the channels' packets are realigned". Only the per-channel fresh timeout is VERIFIED; "up to c" and "c − 1 more" in UR-25 (:420) and in the KL-15 draft are INFERRED for aligned channels.
2. S9 returns `Inconclusive(S9_NO_REQUEST)` before it branches on A or B (s9bench.rs:323-333), but only cell A uses `requested_at`. Sequence: a trace whose predecessor row lacks `request_samples` (any trace from before the probe recorded it), with the booking inside the backlog. Before the fix this was B; now it is INCONCLUSIVE. Only re-judged old traces are affected, because the current probe always writes the field. Fix: move the match into the `pre_stamp_ns > result.after` branch and narrow the spec sentence (design/18 UR-34, the "records no request_samples is Inconclusive" sentence) to cell A.
3. In S9, `S9_ONE_STOP` is checked before `S9_RESUMED` (s9bench.rs:351 vs :356). A trial whose restart block was published before the stop has only one stop, so it is labelled ONE_STOP, not RESUMED. The verdict is right; the reason is misleading in the bench tables. Swap the order, or accept and note it.
4. UR-34 (design/18:581) now carries rationale inside the rule ("the resume is not first rounded to a sample, which would hide up to one sample of a restart above the bound") and history ("without `w` subtracted" in the old-commit sentence). The DA-1 format puts these in the Changes table. rules.py does not catch them.

Notes
- The S9 output row prints `window_ns` and `result_ns` but not the anchor actually used (result or partial predecessor). A NEAR_RESTART verdict caused by the predecessor rule therefore cannot be told apart from bench/results without the raw trace. Consider adding `requested_ns`.
- S4 (unchecked i128) and S7 (the spent Jump flag) are unrealistic edge cases and need no action.
- I built in the main tree with the shared review target and did not touch timestamps. The main tree is not a copy, so AGENTS §7's stale-artifact rule should not bite, but the 71/1/4 passes rely on that.

---- recheck-sol-terra.md

**Recommendation: hold the landing for the remaining documentation fixes.** I found no new major code finding in this re-check.

**Minor**

- The UHD evidence summary still says the radio restarts 50 ms after buffered samples are read and implies that the overflow has already been returned to the reader. That conflicts with the cached-overflow sequence now correctly described in UR-18: the restart can be requested in a partial-samples call before the reader receives the overflow result. Correct the summary as well. design/18-uhd-radio.md (`design/18-uhd-radio.md:27`)
- The changed accepted-spec text includes rationale and test-infrastructure explanation inline, including why rounding matters and why the fake cannot stagger channels. Move that material to the decision record or changes table, leaving the normative rules and test lines in the required format. UR-17 (`design/18-uhd-radio.md:331`), UR-34 (`design/18-uhd-radio.md:581`)

**Sol findings**

- **V1 — closed.** The calculation subtracts the recorded root-tick resume before rounding; tests cover the reported boundary, 3 Hz and a resume before the clock origin. Calculation (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2613`), tests (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:4490`)
- **V2 — closed.** A short predecessor moves both deadlines to its start; missing request size is inconclusive. The hardware probe records that size, and the tests retain an A case inside the earlier window. Classifier (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:320`), probe (`crates/ezsdr-radio-uhd/tests/common/probe_device.rs:647`), test (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:1233`)
- **V3 — closed, with the format correction above.** The whole-call promise is corrected and the multi-channel consequence is stated. Omitting a staggered-channel FakeDevice test is reasonable under the disposition: the fake delivers channels together, so it cannot rehearse that sequence. The hardware timing remains inferred. UR-17 (`design/18-uhd-radio.md:330`), UR-25 (`design/18-uhd-radio.md:420`)
- **V4 — closed.** Both restart paths validate the restart and head before changing the stream; the scripted fault is re-armed on failure. The test retries with a shorter wait. Implementation (`crates/ezsdr-radio-uhd/src/device.rs:549`), test (`crates/ezsdr-radio-uhd/src/device.rs:3259`)
- **V5 — closed.** One stop is inconclusive and two are required; the rehearsal comment no longer claims the fake exercises the overtaking fault. Classifier (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:340`), rehearsal (`crates/ezsdr-radio-uhd/tests/fake.rs:12428`)
- **V6 — closed.** The historical commit’s overflow row alone becomes unmeasured for comparison; the test also keeps a different commit’s row measured. Comparator (`crates/ezsdr-acceptance/tests/measurements.rs:16`)
- **V7 — not fully closed.** UR-18, the fake comment and the bench correction are fixed, but the conflicting UHD summary remains as noted above. UR-18 (`design/18-uhd-radio.md:349`)

**Note:** `rules.py` passed with the requested base and rename map; `git diff --check` passed. I did not run Rust tests, mutation rows or hardware trials. The available fix-round mutation log contained no final row outcomes, so I cannot independently confirm that the changed rows were killed.
---- recheck-w-terra.md

**Major**

- **The Run-path D5 verdict is no longer tested.** In the block-500 Run, the extracted result may be 143,500,005 ns against a 143,500,000 ns bound, so `s4_decisions` should say “above.” The test replaces that result with 143,500,000 ns before calling the verdict, and therefore asserts “at or below” instead. The same substitution occurs in T16. This leaves U1’s intended Run-to-verdict check open; the synthetic boundary checks still test `s4_decisions` itself. fake.rs:13211 (`crates/ezsdr-radio-uhd/tests/fake.rs:13211`), fake.rs:13187 (`crates/ezsdr-radio-uhd/tests/fake.rs:13187`), s4bench.rs:736 (`crates/ezsdr-radio-uhd/tests/common/s4bench.rs:736`).

**Minor**

- The emitted measurement record still describes the old sample-rounded formula. For a resume one root tick before the grid, it describes 144,996,000 ns while the implementation reports 144,996,005 ns. Consumers cannot reproduce the recorded figure from its stated rule. measurement.rs:3134 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:3134`), measurement.rs:2620 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2620`).
- **W4 is not fully closed:** UR-17 still embeds the UHD evidence and rationale in normative rule text; UR-34 retains the cached-overflow rationale. The requested DA-1 move to the Changes record was incomplete. design/18-uhd-radio.md:331 (`design/18-uhd-radio.md:331`), design/18-uhd-radio.md:584 (`design/18-uhd-radio.md:584`).
- The ±25 ns test allowance has no demonstrated deterministic bound. The fake’s root Authority and device each floor time from different anchors; an exact re-anchor can remove a one-tick difference. Scheduling decides which anchor is read, and therefore can change an unsanitized D5 verdict at the boundary. The evidence supports a clock-model artefact, **not an early return from sleep**: the hook records immediately after sleep, and the elapsed subtraction implements the accepted rule. It does not establish that five ticks is a guaranteed maximum. authority.rs:141 (`crates/ezsdr-radio-uhd/src/authority.rs:141`), authority.rs:783 (`crates/ezsdr-radio-uhd/src/authority.rs:783`), rx.rs:260 (`crates/ezsdr-radio-uhd/src/provider/rx.rs:260`).

**Mutation assessment — by inspection, not a new mutation run**

- **OVR-11:** approximately 444,996,000 ns versus T16’s 144,996,000–144,996,025 ns window; killed.
- **OVR-13:** 144,996,000 ns reported as G versus the 140,000,000 ns profile limit in its synthetic test; killed.
- **OVR-20b:** packet 1,000, one-sample-early case gives 139,005,000 ns as G versus the 140,000,000 ns limit; the test expects one violation, so it is killed.
- **OVR-30:** `Incomplete` with no estimate versus required `Success` and 144,000,000–144,000,025 ns; killed.
- **OVR-31:** `complete = true` with a missing packet or block versus required `false`; killed.
- **OVR-32:** 144,996,000 ns versus exact expected 144,996,995 ns; killed. The negative case also differs. mutations.json:37462 (`plan/maintenance/tools/mutations.json:37462`), measurement.rs:4515 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:4515`).

**Disposition check**

- **W1 closed for the reported whole-call bound:** UR-17 and UR-25 remove it. design/18-uhd-radio.md:331 (`design/18-uhd-radio.md:331`)
- **W2 closed:** missing predecessor request size is checked only for A; B has a regression test. s9bench.rs:339 (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:339`)
- **W3 closed:** resumed is checked before the incomplete stop pair. s9bench.rs:361 (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:361`)
- **W4 not closed:** see minor above.
- **W5 closed:** the evidence summary now describes the cached-overflow sequence. design/18-uhd-radio.md:27 (`design/18-uhd-radio.md:27`)
- **W6 closed:** the output includes the selected requesting-call stamp. s9bench.rs:879 (`crates/ezsdr-radio-uhd/tests/common/s9bench.rs:879`)

No files were changed, and I did not run builds, tests, or mutation rows.
---- recheck-x-terra.md

- **X1 — not fully closed (major).** Both wrong-bound examples now fail the literal bound assertions: 144.996 ms for block 500, or a block-based bound for T16. But the tests still replace the Run’s measured `restart_ns` before calling `s4_decisions`, so the actual Run-to-verdict check remains open. fake.rs:13185 (`crates/ezsdr-radio-uhd/tests/fake.rs:13185`), fake.rs:13211 (`crates/ezsdr-radio-uhd/tests/fake.rs:13211`).

- **X2 — not fully closed (minor).** The helper is used only by three fake Run-path tests, and its upper limit is exclusive. But the comment expressly says no bound has been shown, so replacing 25 ns with one sample does not establish a deterministic tolerance. By inspection, neither mutation row filtered to those tests survives inside it: OVR-11 moves the result by approximately 300 ms; OVR-30 fails completeness. mod.rs:571 (`crates/ezsdr-radio-uhd/tests/common/mod.rs:571`), mutations.json:37462 (`plan/maintenance/tools/mutations.json:37462`), mutations.json:37562 (`plan/maintenance/tools/mutations.json:37562`).

- **X3 — closed.** The record now describes the root-tick difference rounded once, matching the calculation. measurement.rs:3134 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:3134`), measurement.rs:2620 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2620`).

- **X4 — closed for the reported evidence and cached-overflow rationale.** They are now in §2; UR-17 and UR-34 retain the operational rules. design/18-uhd-radio.md:28 (`design/18-uhd-radio.md:28`), design/18-uhd-radio.md:332 (`design/18-uhd-radio.md:332`), design/18-uhd-radio.md:585 (`design/18-uhd-radio.md:585`).

Read-only inspection; no tests or mutation rows were run.