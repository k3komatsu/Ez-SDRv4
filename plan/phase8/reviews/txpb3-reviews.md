# TXP B3′ — reviews (Sol code review; Opus and Terra re-checks)

## sol-code

I would hold B3′ acceptance and the day‑2 S6 run until the verdict and TX shutdown checks are fixed. I reviewed `3a108d5b..HEAD` read-only. I did not build, run mutations, or use the bench.

### Major

1. **B3′ can pass when the TX Stop fails to close the burst.** `Repeat sends → Stop → UHD accepts zero of the two EOB samples`. The Provider records `tx_close` as uncertain, while the quiet probe increments the EOB counter and B3′ can print `PASS`. An underflow recovery can also issue an EOB in the gap between the open check and Stop, so the first counter increment is ambiguous. Record the successful Stop close with its timestamp and compare the unrounded duration. The current poll can fail an on-time close if the observer is delayed, and integer milliseconds can pass a close just over 1 s. `crates/ezsdr-radio-uhd/tests/common/probe_device.rs:637`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:319`, `crates/ezsdr-radio-uhd/src/provider/tx.rs:899`, [UHD 4.10 send contract](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/include/uhd/stream.hpp)

2. **B3′ can pass with no RX samples after the first restart.** `Initial RX delivers a block → Stop/set/start succeeds → successor receives only timeouts → repeat every second → TX Stop succeeds`. B3′ checks for an RX SampleClock only once. Each successor resets the silence timer, and the next cut can arrive before the successor has been running for the full 1 s that triggers device loss. The trial can report all cycles successful and zero overflow without exercising duplex reception after the first cut. Require sample progress for each successor and rehearse a silent successor. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:290`, `crates/ezsdr-radio-uhd/src/provider/rx.rs:485`, `crates/ezsdr-radio-uhd/src/provider/rx.rs:638`

3. **Missing evidence can hide a known B3′ failure.** `RX_OVERFLOW=1 → pre-Stop TX evidence is missing → trial finishes`. The verdict skips all failure checks for that trial and prints `INCONCLUSIVE`, even though the completed trial has a decisive counter violation. The unit test explicitly pins this precedence. Preserve independently observed failures. Separately, a policy termination or cleanup bound can panic in the shared `Run` helper before `b3_run` prints its promised verdict. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:403`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:569`, `crates/ezsdr-radio-uhd/tests/common/run.rs:293`

4. **`--star` can report `PASS ref_locked=1,1` with a stale handle‑0 lock.** `Both lock → handle 0 is sampled → handle 0 loses lock while PPS/time checks still succeed → handle 1 is sampled`. The tool returns 0 and prints the old `1` for handle 0. The runbook’s `1,1` filter cannot detect it. Recheck both after the observation interval and gate star PASS on those readings. The lock-loss sequence on hardware is inferred. The stale read and unconditional PASS are visible in code. `plan/phase8/tools/sync_check/sync_check.c:184`, `plan/phase8/bench.md:2560`, [UHD 4.10 X300 lock sensor](https://raw.githubusercontent.com/EttusResearch/uhd/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp)

5. **The S6 procedure can mistake a failed Docker query for TX off.** `Start the repeating source → lose Docker control while the container keeps running → call s6stop`. The signal error is discarded, the failed listing yields empty stdout, and the next step treats empty output as permission to proceed. Require a successful stopped-state check before rewiring or changing attenuation. `plan/phase8/bench.md:2539`, `plan/phase8/bench.md:2592`

### Minor

- **Day‑2 retries can read stale results.** `hw` creates numbered logs on retries, while C and H4 grep the original filenames. The OctoClock-unavailable path also skips E‑1’s floor and level checks, yet E‑2 still asks for comparison against those measurements. `plan/phase8/bench.md:1951`, `plan/phase8/bench.md:2395`, `plan/phase8/bench.md:2468`, `plan/phase8/bench.md:2602`
- **The measurement still perturbs RX and loses scheduler evidence.** Even in quiet mode, every receive appends to an unbounded mutex-protected control log. A missing `schedstat` also discards otherwise readable policy, and missing RX or control threads print zero wait. A probe-induced overflow is plausible and unmeasured. `crates/ezsdr-radio-uhd/tests/common/probe_device.rs:575`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:149`
- **Two helpers duplicate existing behavior.** `cycle_keys` tests a second list of RX keys that the driver never uses. The trial also repeats `measurement::await_tx`’s two startup calls. Remove the duplicate key list and reuse the startup helper. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:288`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:362`, `crates/ezsdr-radio-uhd/tests/common/measurement.rs:2049`
- **Mutation anchors are unique, and several can be shorter.** All 43 matched once and name a test. `TXPB3-34` needs only the unique `<=` token. `TXPB3-39` includes an unrelated constructor. `TXPB3-33` can survive its named killer if the EOB arrives before the first poll. The implementer reports a kill, but that schedule remains possible. I found no runtime scaffolding added solely for an anchor. `plan/maintenance/tools/mutations.json:34647`, `plan/maintenance/tools/mutations.json:34707`

### Note

The restart uses the Session’s configured lead. The rate and 1 s limit are B3′ acceptance inputs. The cycle time conversion still uses the fixture’s literal 200 MHz through `common::ms`. The Provider enforces that rate today, so use the shared profile value to avoid drift. The default suite brackets event counts, policy, and the integer verdict threshold, and rehearses the real booking order and counter delivery cap. It leaves the observed EOB timing and successor sample progress untested. `crates/ezsdr-radio-uhd/tests/common/mod.rs:67`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:301`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:539`, `crates/ezsdr-radio-uhd/tests/fake.rs:11735`

### Independent scenarios and outcomes

- **Wrong EOB or deadline verdict** — holds. Failed closes, recovery EOBs, and poll timing can change the verdict.
- **Missing evidence hides a fault** — holds. Counter failures can be suppressed, and an unexpected Run end can omit the verdict.
- **Restart creates or conceals a receive failure** — silent successors can pass. The supported rate and master clock are checked by the Provider.
- **Probe or scheduler observation changes the result** — residual probe work and missing scheduler data are confirmed. A probe-induced overflow remains unmeasured.
- **Star passes without both devices locked** — stale handle‑0 lock holds. Duplicate-handle acceptance was not established.
- **Bench command or reference mix-up** — stale retry logs and the missing E‑2 baseline hold. The nominal address order is consistent, with #2 sourcing the daisy chain and the OctoClock feeding both in star.
- **Unsafe RF sequence** — the nominal owner checks, slot A, 0 dB, 1 GHz, and pre-splitter attenuation are present. The failed-stop sequence leaves TX state unknown while the procedure advances.
## recheck-opus

# B3′ fix round 625d267f — Opus re-check (read-only)

Checkout `/home/komatsu/local_work/Ez-SDRv4-b3` (work/b3). Nothing built, run, formatted or edited. Did not read `recheck-terra.md`.
Process note: I wrote the scenarios below after reading sol-code.md and before the fix diff; I read dispositions.md after the diff. So they are not fully independent of the commit message. The flush sequence in M1 came up while I was checking, not in my first list.

## Own failure scenarios (written before the fix)
- M1: (a) the Stop's 2-sample close accepts 0 or 1 sample, and some *other* complete EOB counts as the Stop's end (a recovery close, a reopen flush); (b) an underflow-recovery close lands between the stamp and the Stop; (c) a close split over several sends; (d) the Stop's own close stamped before the Stop's stamp, giving a false `none`; (e) the probe clock and the Stop stamp on different axes; (f) 1000.4 ms rounds to a pass; (g) a slow poller inflates the time.
- M2: (a) a successor with only timeouts; (b) the last cycle's successor never checked; (c) a successor whose first block comes after the next cycle's Stop; (d) a successor that delivers its first block and then stalls under 1 s; (e) an extra SampleClock (overflow restart) hides a silent one.
- M3: (a) a counter failure plus missing evidence gives INCONCLUSIVE; (b) a panic skips the verdict; (c) after a panic the device keeps transmitting, or a next trial runs on it.
- M4: (a) a stale handle-0 lock; (b) a lock lost and regained inside the window; (c) the non-star verdict changed.
- M5: (a) a failed `docker ps` reads as empty; (b) a failed `docker stop` is ignored; (c) the return status is lost by `local x=$(…)`.

## Verdicts

### M1 — PARTLY closed (Sol's own sequence still PASSes)
Closed: a failed or short close no longer counts (`probe_device.rs:656-658`). Only sends entered at or after the stamp count (`probe_device.rs:219-221`). The stamp and the closes share one axis, `clock_ns` (`txp_b3.rs:359`, `probe_device.rs:646,654`). The time is the probe's return stamp, so poll delay drops out (`txp_b3.rs:367-375`). The comparison is in ns (`txp_b3.rs:421`). A close is never split: `close_device_burst` makes one send and has no retry (`provider/tx.rs:896-911`).

**Not closed (major).** The UR-22 recovery flush that follows a failed Stop close is counted as the Stop's close:
1. The repeat is open. `stop_stamp` is taken and the stream-scoped TX Stop is submitted.
2. uhd-tx `end_open` → `close_device_burst` → `tx_send(2 samples, at=cursor, eob)` returns `Ok(0)` or a non-lost `Err`. The result is `DeviceEnd::Uncertain`, with a `tx_close` reject note (`provider/tx.rs:899-909`).
3. The next `pass()` sees `needs_reopen()` (`provider/tx.rs:267-268`). `streams.stop` is set only by `Provider::stop` at Run end (`provider/mod.rs:830`), so `reopen_streamer` proceeds and sends the T3 flush `tx_send(4 zeros, at=None, sob, eob)`, which returns `Ok(4)`. This is the sequence pinned by `ur_22_tx_stop_preserves_recovery_for_later_bursts` (`provider/tx.rs:2155-2184`).
4. The probe pushes the flush into `closes`: eob, every sample taken, entered after the stamp. `first_close_since` returns it, `stop_to_tx_end_ms` is a few ms, and the result is `VERDICT b3 PASS`. The Provider's own record says the close was uncertain.

The new probe test even uses the flush shape as its "close" (`fake.rs`, `a_probe_counts_only_a_complete_close…`: `tx_send(0, &[&zero4], None, true, true)`, which `send_class` calls `Flush`, `probe_device.rs:37-39`).
Fix (small): push only `class == SendClass::Close` (timed, at most 2 samples, eob, not sob; `probe_device.rs:42`). Then change the probe test's close to that shape, and add a rehearsal in which the Stop's close is short (a fake fault on the Close send) and the trial gets `stop_to_tx_end_ns == None`, so FAIL. If such a rehearsal is impractical, also FAIL a trial whose Manifest carries a `tx_close` reject row.

Residual (minor, also before the fix): `resume_repeat` sends an ordinary timed 2-sample close on every TX underflow (`provider/tx.rs:1105`), and underflows are expected (`tx_underflow` is never judged).
- (i) If one is entered between `stop_stamp` and the Stop reaching uhd-tx, it counts as the Stop's close. That gives a short time, or masks a failed Stop close.
- (ii) If one is entered in the few ms between the open check and the stamp, the repeat sits paused with no device burst. The Stop then sends no EOB, and the trial fails with `stop_to_tx_end_ms=none` although TX was off.

Both need an underflow inside a window of a few ms. A cheap guard: the Manifest's `timing` rows `what: tx_resume` (`provider/tx.rs:1130`) with `at` after the open check's start → `not_open` (INCONCLUSIVE).

Note (INFERRED, pre-existing): the measured end is the host return of a close timed at the cursor (`provider/tx.rs:893-897`), not the RF end at `at`. It under-reads by at most the TX send lead, which is small against 1 s.

### M2 — PARTLY closed
Closed: a successor with only timeouts. Each successful cycle must add one receive SampleClock before the next cycle is booked (`txp_b3.rs:274-284,331`). The last cycle's successor gets up to 500 ms of device time (`txp_b3.rs:341-343`). One clock per segment is registered at its first block with `len > 0` (`provider/rx.rs:486,708-712`), so (c) a successor cut before any block counts as silent, which is right at `update_ms` 1000. (e) An extra clock from an overflow restart can hide a silent one, but the overflow itself FAILs. The rehearsal `b3_a_silent_successor_fails…` (Silence from 2.7 s) goes red if `note_silent_successor` or its comparison is reverted (TXPB3-48, -50). The clean rehearsal asserts `silent == None`, so a false silent also shows.

Not closed (the rest of Sol's "require sample progress"): (d) the successor delivers its first block, then `rx_recv` only times out (no overflow, no error) until the next cycle ~990 ms later. The clock is registered, and the Module's loss bound needs more than 1 s of silence *and* more than 1 s since the stream started (`provider/rx.rs:638`), so the next cut always comes first. The result is PASS with the receive dead for about 99 % of every cycle. How likely this is on an X310 is INFERRED (example: a stale stream stop landing after the restart). The disposition promised a quiet-safe probe sample counter; the code counts SampleClocks instead, so the record does not match. Fix: an atomic sample count in the probe's `rx_recv`, read at each cycle check. Require at least, say, half of `update_ms × rate` between checks, and rehearse it with a fault that stops delivery after the first block. Otherwise the orchestrator records it as a known limit of B3′.

### M3 — CLOSED
Counters, refusals and a silent successor are judged whatever is missing; only the Stop time (`not_open`) and the policy (no uhd-tx thread) become open (`txp_b3.rs:402-430`), and FAIL wins (`txp_b3.rs:440-457`). Unit tests: `b3_a_counter_failure_stands…`, `b3_a_trial_that_cannot_show…`. A panic is caught per trial and becomes a stop (`txp_b3.rs:531-532`). The loop then breaks, so no later trial uses the device (`txp_b3.rs:534-537`), and the stop line and the verdict are always printed (`txp_b3.rs:545-549`). During unwind, `Run`'s `Drop` finishes the Run (`common/run.rs:309-316`), so the Provider's stop and TX cleanup run before `catch_unwind` returns. The rehearsal `b3_a_panicking_trial…` goes red if `catch_unwind` is removed. It panics without a live Run, so the cleanup during unwind is covered only by `Run`'s own contract.
Minor: (1) an Err or panic after a trial already holds decisive evidence (for example a silent successor, then a device loss before `finish`) throws that trial away: INCONCLUSIVE, not FAIL. Still never a PASS. (2) bench.md:2454 greps `^B3 trial\|VERDICT b3\|EZSDR-INFRA` and so misses the `B3 stop: … power-cycle the board` line. bench.md:2456 says to re-run once on INCONCLUSIVE without telling a stopped run (power-cycle first) from an open one. Add `B3 stop` to the grep and to the instruction.

### M4 — CLOSED
With `--star`, both locks are read again after the edge observation, and PASS needs `1,1`, else REFUSED (`sync_check.c:194-195`). Handle 0 is switched and its lock is awaited first (`sync_check.c:184-186`). `align --star` goes through the same `separate()` gate (`sync_check.c:352-354`). Non-star: the verdict is unchanged. `lk[0]` is now read after the edges, not before `set_time`; that changes the display only, plus one more sensor read that could print ERROR. Residual (INFERRED improbable): a lock lost and regained inside the window does not show. No automated red-on-revert: `selftest` does not cover `--star`, which is a hardware tool.
Minor: the S6 line's `ref_locked` after the capture is INFO with exit 0, and the S6 grep (bench.md:2588) does not count it. The runbook only says "look".

### M5 — CLOSED
`local left` is declared apart from the assignment, so `$(docker ps …)`'s status survives. Every docker call is checked, and `S6 TX stopped` prints only after a successful empty listing, otherwise UNKNOWN with `return 1` (bench.md:2545-2552). I sourced the function with a stub `docker` (sleep removed). Results: ok → `S6 TX stopped` rc 0; `ps` fails → UNKNOWN rc 1; still running → UNKNOWN rc 1; `stop` fails → UNKNOWN rc 1. Every later step gates on the text `S6 TX stopped` (bench.md:2552,2587,2591,2599,2612); the status is not chained. That is enough for a manual procedure. No automated test, which is expected for runbook text.

## Mutation rows
- TXPB3-33 (`stop_stamp = 0`): killed deterministically by `stop_stamp_ns >= 2e9` on the manual clock.
- TXPB3-44 to -48, -50 to -52: their killers are pure or event-driven. -44, -45 and -46 test the probe with `pause()` on the manual host, so they are deterministic.
- **TXPB3-49 (`advance_until(…, 0,`) — not deterministic (minor).** The b3 test thread does not `drive()` the manual clock, and that clock runs at real time while every participant is idle (`src/host.rs` M5/M6). A shard that stalls the test thread longer than the restart lead plus the first block lets the last successor register before the single check, so the row survives. This is the shape of Sol's m4. Either retarget it to a test where the last successor is silent only after the last cycle (Silence placed after the final booking), or accept it with a note.
- The rehearsal assertion `stop_to_tx_end_ns < 500_000_000` (`fake.rs`, `b3_rehearses…`) is partly a wall-clock bound for the same reason: Kernel and uhd-tx wake latency on a running clock. No row needs it; TXPB3-33 is killed by the stamp assertion. Loosen it or drop it.
- In the silent-successor rehearsal, about 400 ms of clock lies between the Stop and the last successor's 1 s loss bound (start ≈ 3.0 s + lead; silent since 2.7 s). A loaded host could reach `DEVICE_LOST` before `finish()`, and the test would fail on correct code. Small margin; consider `Silence` later, or a shorter `seconds`.
- Evidence: `mut-all.log` is the pre-fix run (17:52, old row-33 name). The kills of 44 to 52 rest only on the implementer's report (57/57); I did not see a log of them.

## Minors (docs and records)
- bench.md:2456 and 2458: the PASS list has no silent-successor criterion, and the trial line format lacks `silent=` and shows integer `stop_to_tx_end_ms` (it now prints 6 decimals). "Stop の完了" should now read: the return of the first complete close sent after the Stop's submission.
- The `ms_text` doc says "three decimals"; the code prints six (`txp_b3.rs:434-437`).
- The M2 row of dispositions.md names a probe sample counter, but the fix counts SampleClocks.

## recheck-terra

**I would hold B3′ acceptance.** M1 remains open: the probe still cannot reliably attribute an EOB to the TX Stop. The other fixes close the original verdict cases, with testing gaps noted below.

1. **M1 — Partly closed.** The probe rejects a partial send and measures the successful send’s return on the same clock as the Stop stamp; the verdict compares unrounded nanoseconds. The Provider attempts its two-sample close in one send, so a partial acceptance is correctly treated as uncertain rather than a completed split close. `crates/ezsdr-radio-uhd/tests/common/probe_device.rs:642`, `crates/ezsdr-radio-uhd/src/provider/tx.rs:899`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:420`.

   **Remaining major — wrong Stop verdict:** the test stamps *before* submitting Stop. If recovery enters a successful EOB after that stamp but before submission, it can be credited as the Stop close; a subsequent failed Stop close can therefore pass. Conversely, a recovery close can enter before the stamp and finish after it, while Stop finds the burst already closed: the probe excludes that close and can fail the trial for a close it cannot attribute. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:359`, `crates/ezsdr-radio-uhd/tests/common/probe_device.rs:217`.

2. **M2 — Closed for the specified observation rule.** The initial stream must produce a SampleClock; before each next cycle the test checks that every admitted predecessor added one, and it waits for the final successor before judging it. A successor first delivering after the next cycle’s Stop remains recorded as silent; a later clock cannot erase that finding. The silent-successor FakeDevice rehearsal exercises the failure path. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:313`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:329`, `crates/ezsdr-radio-uhd/tests/fake.rs:11799`.

3. **M3 — Partly closed.** Completed trials now preserve counter and refusal failures even when other evidence is missing; a caught trial panic produces a stop and verdict and prevents later trials on that device. A live `Run` attempts cleanup during unwinding, but the new panic rehearsal panics **before starting a Run**, so it does not establish that a panic after TX starts stops the device or exercises cleanup failure. The procedure instructs a power-cycle after a stopped trial. `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:402`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:530`, `crates/ezsdr-radio-uhd/tests/common/run.rs:305`, `crates/ezsdr-radio-uhd/tests/fake.rs:11815`.

4. **M4 — Closed for the stated stale-read case.** Both locks are sampled after edge observation and star PASS requires both readings to be one. The non-star path retains its prior verdict condition, although its reported handle-0 reading is now refreshed. There is no identified default-suite rehearsal that would turn red if this C fix were reverted. `plan/phase8/tools/sync_check/sync_check.c:193`.

5. **M5 — Closed for the stated Docker-query failure.** A failed listing or stop returns nonzero and prints `UNKNOWN`; success requires a successful empty listing. The procedure makes the explicit stopped message, rather than the shell return status, the operator’s condition for proceeding. The following shell command itself is not conditional on that status, so the protection is procedural. No default-suite rehearsal was identified for a revert. `plan/phase8/bench.md:2545`, `plan/phase8/bench.md:2584`.

**Mutation and rehearsal limitation:** TXPB3-44–48 and 50–52 have assertions targeting their named changes; TXPB3-33 now asserts the manual-clock Stop stamp directly. **TXPB3-49 is not deterministically killed:** its named rehearsal can see the final successor’s first clock before the zero-wait check, in which case removing the wait leaves `silent=None` and the mutant survives. It needs a controlled delayed final successor. The M1 rehearsal likewise tests probe filtering, not attribution across Stop submission. `plan/maintenance/tools/mutations.json:34807`, `crates/ezsdr-radio-uhd/tests/fake.rs:11729`, `crates/ezsdr-radio-uhd/tests/fake.rs:11830`.

No tests or mutations were run in this read-only review.
## recheck2-opus

# B3′ re-check 2 (c1a9c89b) — Opus, read-only

Checkout `/home/komatsu/local_work/Ez-SDRv4-b3` (work/b3, HEAD c1a9c89b). Nothing built, run, formatted or edited. I did not read `recheck2-terra.md`. Paths below are under `crates/ezsdr-radio-uhd/` unless stated.

## My own sequences (written before reading the fix)
- R1-a: the Stop's close returns `Ok(0)`, and the reopen flush after it (4 zeros, untimed, sob+eob) counts as the end. Wrong outcome: PASS.
- R1-b: an underflow recovery close is entered after the stamp, before the Stop reaches uhd-tx, and the payload resumes. Wrong outcome: the recovery close is credited, giving a short time, or it hides a failed Stop close.
- R1-c: as R1-b, but the poll runs between the recovery close and the resumed payload. Then the payload rule has nothing to see yet.
- R1-d: a recovery close is entered between the open check and the stamp, and the repeat is paused with nothing sent when the Stop arrives. The Stop closes nothing. Wrong outcome: `none`, so a false FAIL.
- R1-e: the Stop's own close is followed by a payload, or by another trailing send that the payload rule then counts against it. Wrong outcome: false `none`.
- R1-f: the guard fires on most trials at 100 MS/s. Wrong outcome: B3′ is always INCONCLUSIVE.
- R1-g: the guard's tick and the Manifest's `at` are on different axes, or the Manifest's row bound drops late `tx_resume` rows.
- R1-h: another close path enters a complete Close after the stamp with no payload after it, so it is credited (abandonment).
- R2-a: a successor delivers one block, then only times out. Wrong outcome: PASS.
- R2-b: the first interval includes the start-up. Wrong outcome: false FAIL.
- R2-c: the last interval is short or unjudged.
- R2-d: an interval shortened by a late driver or by the restart's own gap gets a false FAIL.
- R2-e: the probe count and the device-time boundaries are skewed by host lag.

## R1 — CLOSED (one untested wiring, minor)
- R1-a closed. Only sends of class `Close` are recorded (`tests/common/probe_device.rs:683`). `send_class` makes the flush `Flush` (`probe_device.rs:38-39`), and the Close shape is a timed EOB of at most 2 samples with no sob (`:42-43`). The Stop's `close_device_burst` (`src/provider/tx.rs:896`) and `resume_repeat`'s close are exactly that shape. Rehearsal `b3_a_stop_close_that_took_nothing_is_no_completion_and_the_trial_fails_on_the_fake` (`tests/fake.rs`, ~11846) gets `stop_to_tx_end_ns == None` and FAIL `stop_to_tx_end_ms=none`. FAIL is the right verdict: the Stop's EOB never reached the device, and the Provider records a `tx_close` reject row (`tx.rs:903`).
- R1-b closed. `first_close_since` skips every close entered before the latest payload entry (`probe_device.rs:229-232`). `last_payload` is stamped on the same `clock_ns` axis and for Start and Continuation only (`:677-679`). uhd-tx is one thread, so its sends are ordered. The probe unit test pins this with the manual clock: recovery close → payload → Stop's close gives the later one (rows 53 and 54).
- R1-c and R1-d: the payload rule cannot catch these, but the `tx_resume` guard does (`tests/common/txp_b3.rs:425-428`). `resume_repeat` writes the row right after its close, with `at = core.now()` (`tx.rs:1108,1130`), which is ≥ the open-check tick. The trial becomes `not_open`, and `trial_judgement` puts that under open, not failures (`txp_b3.rs:473`). That gives INCONCLUSIVE, never a credited PASS and never a false FAIL.
- R1-e: no wrong outcome. The poll breaks on the first close it accepts (`txp_b3.rs:411-418`), so a later payload cannot revoke it. After a stream-scoped Stop of the only booking, uhd-tx sends no payload. A flush after an accepted close is neither a Close nor a payload.
- R1-f: no, not "always". The guard counts `tx_resume` rows from the open-check tick (`txp_b3.rs:388`) to the end of the Manifest. After the Stop's close no repeat is left to resume, so the window in practice runs from the open check to the Stop's close. That is the open wait until the first send row (immediate at 100 MS/s), the `/proc/self/task` read and the Stop latency, about ms to tens of ms. P(INCONCLUSIVE per trial) ≈ underflow rate × window. It only takes over at tens of underflows per second. B6/B7 treat any `tx_resume` as a broken precondition (`tests/common/mod.rs:695`), so a working X310 bench should see nearly none (INFERRED).
  - Caveat: the window contains the one stretch where the probe is not quiet (`txp_b3.rs:392-395`) and builds a row per call at 100 MS/s. That load could cause the underflow it then reports, and a read-only review cannot bound it.
  - Bench discriminator: the same `the repeat was resumed` reason on every trial points to the probe's window, not to the Module. The trial line's `tx_underflow` shows the background rate.
- R1-g: no defect. `core.now()` is the root tick (`src/provider/core.rs:982-984`). The driver's `domain` ticks at MCR, because the clean rehearsal's 5 cycles at 200 ms in 1 s depend on it. Existing fake checks compare a timing row's `at` with root ticks derived from `run.now()` and the SampleClock origin (`tests/common/n47s5.rs:778-783`, `tx_stop_applied` against `next_k`), so the guard's comparison is on one axis (VERIFIED by those tests, not by a B3 test). The timing bound keeps the first `record_rows_per_kind` = 100 000 rows of each kind (`src/provider/core/records.rs:45-60`, `tests/common/mod.rs:705`). A 30 s trial cannot reach that with `tx_resume` rows.
- **Not pinned (minor):** the guard's wiring at `txp_b3.rs:425-428`. Delete it and every test stays green. `b3_a_recovery_after_the_open_check_makes_the_stops_time_unreadable_on_the_fake` arms the underflow before the open-check window. The recovery's EOB is then seen by `repeat_open` first, and the assertion only checks `not_open.is_some()` (the report says the same). Only the pure `resumed_since` is tested (row 59). Cheap fix: a second hook right after the open check (`probe.quiet(true)` → `trial.not_open = …`), arm the underflow there, and assert the reason text `"the repeat was resumed"`.

## R2 — CLOSED (last interval excepted, as stated)
- R2-a closed. The probe counts channel 0 samples of every `RxRecv::Samples`, quiet or not (`probe_device.rs:633-635`, `:634`). Each interval between cycle checks is judged (`txp_b3.rs:359-370`). A successor that delivers one block and then times out gives a fraction of about 0, so `rx starved (cycle k …)` is a FAIL (`:470`).
- R2-b: no wrong outcome. `interval_start` is taken after the first receive SampleClock (`:348`), and the first check comes one step after `begin`. Start-up is not inside the first interval.
- R2-d: no wrong outcome. `elapsed` is the actual `run.now()` difference, not the planned step (`:360-361`). A late check shortens the next interval, and one under half a step is skipped (`:298`), never failed. A restart's gap (untimed Stop plus the 10 ms receive lead) is about 1–2 % of 1000 ms, against a floor of 0.5.
- R2-e: harmless. Pipeline latency shifts samples between neighbouring intervals; over 1 s it is negligible.
- R2-c, the limit: the last interval runs from the last booking to the successor wait. It is normally far under half a step (`window` is a multiple of `update_ms` at the defaults), so `rx_fraction` returns `None`. A last successor that delivers one block and then dies therefore still passes. It is detected only if it delivers nothing (the SampleClock rule). One cycle out of 29 per trial; a systematic fault would also hit the earlier cycles. Minor; record it as a stated limit of B3′.
- The interval naming matches `note_silent_successor`: index = the cycle booked last. The silent rehearsal's `starved ≤ silent` holds by construction.

## R3 — CLOSED
`b3_a_panicking_trial_is_a_stop_the_transmit_is_closed_and_the_verdict_line_is_still_printed_on_the_fake` (`tests/fake.rs` ~11821) panics from the hook after the cycles, so the repeat is playing. It asserts a `tx_send` happened, a `sob=false eob=true` send (only the unwinding's `end_open` close sends one on a clean fake), `close_streams` as the last fake call, the `B3 stop` line and `VERDICT b3 INCONCLUSIVE trials=0/2`. Removing `catch_unwind` makes it panic. Row TXPB3-51 kills it through the `run.stopped` text, deterministically.

## Reverts and killers
- 44, 45, 46, 53, 54: the probe unit test, on the manual clock with `pause()`. Deterministic. Reverting the class filter (46) lets the flush after the failed close count, and the `None` assertion fails.
- 55–59: pure. Deterministic.
- 60, 61: the clean rehearsal. The fraction becomes exactly 0 in a judged first interval of about one step, so `starved` is Some. Deterministic whatever the timing. The opposite risk, a clean run dropping under 0.5 on a loaded host, depends on the fake's manual clock not advancing while a participant is runnable (INFERRED, not run). The implementer reports 20 runs of about 0.93.
- `mut-round2.log` (18:30, HEAD's rows) has 65/65 killed. Every row 44–48 and 50–61 is `killed` with `reruns: 0` (log lines 13–137).
- 49 was removed rather than made deterministic. That is acceptable: the wait stays, and its need is on the bench.

## New majors
None.

## Minors
1. The guard's wiring is unpinned (R1 above).
2. The last interval is unjudged by the fraction (R2-c): record it as a B3′ limit in bench.md or the dispositions.
3. **Record mismatch (R4 disposition):** the report and R4 say the `< 500 ms` wall bound was dropped, but it is still there: `tests/fake.rs:11745` `ns < 500_000_000`. Drop it, or correct the report and dispositions.
4. INFERRED, rare: an abandonment close (a payload send that comes up short after the stamp, then `abandon` → `close_device_burst`, `tx.rs:1180-1182`) is a complete Close with no payload after it and no `tx_resume` row. It would be credited as the Stop's end. TX did end then, but not by the Stop. If it lands between the open check and the stamp, the Stop has nothing to close, which gives `none` and FAIL. That is a FAIL of a real Module event at 100 MS/s, so not a test-made one. To guard it, read the Manifest's `rejected` rows for a `tx_send`/`tx_burst` reject at or after the open check, the same way as `tx_resume`. Optional.
5. bench.md (A2) says the Stop's time is unreadable when "Stop の直前に" a `tx_resume` was seen. The code counts any `tx_resume` at or after the open check, including during the Stop's wait. Say 「開いている確認の後に」.
6. The rehearsal `b3_a_recovery_after_the_open_check…` accepts `Inconclusive | Fail`. The injected report is a plain `TxCode::Underflow` at `time_now` (`probe_device.rs:699-706`), so I expect only `tx_underflow`, which is not judged, and INCONCLUSIVE. I did not run it to rule out another judged counter. Robust either way: assert that the verdict's reason never contains `stop_to_tx_end_ms`. That pins the point of the rule: an unattributable Stop is never judged on its time.
7. Checked, no finding: in the silent rehearsal, `starved ≤ silent` and the `cycle()` parser hold. The silence (2.7 s) lies at least ~0.5 s of manual-clock device time after `begin` (≥ 2 s start lead), so the initial stream is never the starved one. Both names use the same index, the cycle booked last.

## recheck2-terra

**R1 and R2 remain open; R3 is closed.** I would hold B3′ acceptance.

1. **R1 — not closed.** My failure sequence: frequent underflows fill the bounded `tx_resume` record; after the open check, another recovery close is accepted, the Stop finds no open burst, and its recovery row is omitted. The probe can credit that close to Stop and the trial can **PASS**. B3 reads the bounded timing section without checking omissions (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:425`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:245`, `crates/ezsdr-radio-uhd/tests/common/mod.rs:716`).

   The short Stop close followed by a reopen flush is now rejected; a successful Stop close followed by a flush remains eligible. The Stop’s own trailing bookkeeping sends no payload (`crates/ezsdr-radio-uhd/src/provider/tx.rs:858`, `crates/ezsdr-radio-uhd/tests/common/probe_device.rs:37`). The payload-after filter does not wait for future payload: the polling loop can take a recovery close before playback resumes, making the recovery guard essential (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:411`). If a recorded recovery occurs after the open check in every otherwise-clean trial, every trial is **INCONCLUSIVE**; whether that happens at 100 MS/s is a bench question.

2. **R2 — not closed.** My failure sequence: the last scheduled restart delivers one block, then only timeouts. The first block satisfies the SampleClock check; `advance_until` returns immediately, and the resulting final interval is shorter than half a step, so its fraction is skipped. B3 can **PASS** although that successor stalls (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:296`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:379`).

   Earlier full intervals, including the initial stream, are judged against 0.5; exactly 0.5 passes and exactly half a step is judged. The interval starts before the restart booking, so restart time reduces the measured fraction and a sufficiently slow restart can itself cause a **FAIL** (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:348`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:359`). Whether the inferred floor tolerates the real X310 restart must be measured.

3. **R3 — closed for the requested rehearsal.** The panic now occurs after repeat startup; the fake records an EOB and stream closure, and the run prints a stopped, INCONCLUSIVE verdict without another trial (`crates/ezsdr-radio-uhd/tests/fake.rs:11823`).

**Rehearsals and mutation rows.** The close/flush and payload-after probe assertions, the fraction boundary tests, and the post-start panic test target their respective changes. But the recovery rehearsal accepts either an open check or the Manifest guard, so reverting the guard need not turn it red; no rehearsal covers the final one-block-then-timeout case. TXPB3-53–59 have directly controlled assertions; 60–61 rely on the clock-driven clean trial, so their determinism under scheduling stalls is not established by inspection. The former TXPB3-49 was removed rather than replaced with the requested controlled delayed-successor killer (`plan/maintenance/tools/mutations.json:34803`).

Minor: the supposedly removed `< 500 ms` rehearsal bound remains (`crates/ezsdr-radio-uhd/tests/fake.rs:11745`).

This was a read-only inspection; I did not run tests or mutation rows, so the red-on-revert and determinism conclusions above are based on the assertions and control flow.
## recheck3-terra

**R1 and R2 are closed for the reported failure sequences.** I found no new major by inspection.

- **R1 — closed.** If a bounded record omits the recovery row, the omission now makes Stop attribution unreadable, so that close cannot produce a PASS. The check also covers omitted rejection rows (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:224`, `crates/ezsdr-radio-uhd/tests/common/mod.rs:716`).
- **R2 — closed.** The final restart is booked at least one step before the window ends, and its interval is measured before the open check. A first block followed by silence therefore cannot pass solely because that interval was too short to judge (`crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:384`, `crates/ezsdr-radio-uhd/tests/common/txp_b3.rs:397`).

**S4 at 100 MS/s:** it does not inherently make every trial INCONCLUSIVE. An ordinary underflow of a resumable repeat takes the resume path and records `tx_resume`; `tx_burst` is recorded when the burst is *not* resumed or another rejection occurs (`crates/ezsdr-radio-uhd/src/provider/tx.rs:1019`, `crates/ezsdr-radio-uhd/src/provider/tx.rs:1422`). Whether these conditions occur in the B3′ 100 MS/s workload remains a bench question. A rejection makes the Stop portion unreadable, but another failed criterion can still make the overall verdict FAIL.

**Rehearsals and rows:** the new assertions should turn red on reverting the respective omission, recovery, abandonment, or final-interval fixes. The final-restart rehearsal also asserts the cycle count, so reverting the scheduling change turns it red, though that assertion alone does not demonstrate the former wrong verdict (`crates/ezsdr-radio-uhd/tests/fake.rs:11821`, `crates/ezsdr-radio-uhd/tests/fake.rs:11894`, `crates/ezsdr-radio-uhd/tests/fake.rs:11936`).

Minor: TXPB3-63 and 69 have direct assertions; 62’s cycle-count assertion and 64–68’s reason assertions target their mutations. However, the fault-driven rehearsals rely on a fixed device-time fault or a 30 ms advance rather than waiting for the injected operation to be observed, so I cannot establish their scheduling determinism from inspection (`crates/ezsdr-radio-uhd/tests/fake.rs:11900`, `plan/maintenance/tools/mutations.json:34927`).

This was read-only: no tests or mutation rows were run, so red-on-revert is an inspection conclusion, not an observed result.