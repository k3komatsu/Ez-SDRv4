# #122 — reviews (Sol plan and code, plan re-checks, sub-step reviews, code re-checks)

## sol-plan.md

**Revise the plan before S1.** R5b and R10 expect outcomes their fixtures cannot produce, R8b requires a device open for checks the UHD layout can answer, and the departure tests leave a timing gap. I reviewed `work/n122` at `a380f339` read-only. The tree is clean. I ran no builds, formatting, or mutations.

#### Independent scenarios and coverage

| Sequence and plausible wrong outcome | Coverage |
|---|---|
| `run` before `hello` starts work, or a malformed frame consumes the next request. | Existing handshake and framing tests cover the common transport. A `run`-specific frame is absent. `tests/protocol.rs:239,1401` |
| Refused `run` or `connect` accepts another start, or a Run that already exists loses its failure Manifest. | R5a, R6, R6b, R8a. The `run` sizes error has a handler assertion. Its wire exit is unpinned. `test-plan.md:39–46` |
| `connect → run` disturbs the Session, or `run → connect/run/status/finish` starts work or closes artifact access. | R4 covers validly formed requests. A wrong-order `run` with invalid sizes is missing. `test-plan.md:38` |
| A supplied or configured profile loses precedence, input bytes are lost, or the Run crosses its horizon. | R1/R2b cover built-in and explicit profiles separately. Configured-default precedence is missing. R10 and the horizon oracle need revision. `test-plan.md:33–37,49` |
| `read` leaks an unreported file, consumes a file on first read, or loses artifacts after a failed Manifest write. | R9 covers the allowlist. Repeat reads and recovery after a read error are unpinned. R13 is optional. `test-plan.md:48,52` |
| The reply precedes device release, or EOF before registration or during the drive misses the Run. | R2a probes the reply boundary. R7a covers a fired watch. R7b/R7c cover EOF during the drive with the synchronization gap below. `test-plan.md:35,43–45` |
| Python returns before reaping on refusal, interruption, or result-construction failure, or leaves a dropped result’s child alive. | P4–P6 and P8/P10–P12 cover the ordinary paths. Cleanup that itself fails is missing. `test-plan.md:65–73` |

#### Major

1. **R5b cannot reach the fit refusal on the planned FakeDevice.** `hello → run(duration_ns=5×10¹⁸)` gives `10¹⁸` ticks at 200 MHz, below `i64::MAX / 2`. Even `u64::MAX` nanoseconds fits. Correct code takes the run path. Use a 1 GHz Simulation Authority for the fit boundary. If one open and release are required in that same test, use a separate UHD binding with that Authority. Raising the FakeDevice’s master clock fails UHD construction. `test-plan.md:40`, `device.rs:435`, `authority.rs:395`, `provider/mod.rs:310`, `lib.rs:402,583`
2. **R8b freezes an avoidable device open.** `hello → connect(rx stream 2)` on the explicit two-channel UHD layout can refuse with zero opens. The Provider builds the capabilities that `initial::expand` counts from the same pure layout the catalogue already parses before opening. A selector typo such as an unsupported key also currently reaches a post-open guard despite requiring only the document. Check these before open and keep hardware-dependent checks, such as front-end identity, on the opened-device side. `test-plan.md:23,47`, `catalogue.rs:178–208`, `provider/mod.rs:274,302–347`, `channels.rs:454`, `initial.rs:31`, [#132](https://github.com/k3komatsu/Ez-SDRv4/issues/132)
3. **R10’s primary oracle fails on correct code, and R2b needs an unambiguous capture.** `run` with an undeclared body chunk leaves it out of `Manifest.inputs` by design. Declare two distinct, unequal-sized inputs in the Spec and assert both verified hashes. For R2b, `receive_spec(10_000)` already queues an initial capture. Clear its output params as the acceptance fixture does, or select the scheduled capture by ID. Otherwise a test can inspect the T0 capture when it expects tick 50,000. `test-plan.md:36,49`, `pipeline.rs:385–428`, `tests/protocol.rs:343`, `sink-capture/src/lib.rs:341,506`, `ezsdr-acceptance/tests/uhd.rs:241`
4. **Profile precedence and duration conversion can regress while the success tests stay green.** `run(profile=None)` can ignore a configured profile and still pass R1/P8/P9. Exercise a distinctive configured profile with feeds, then an explicit override with that same config. Separately, treating 100 ms as 100 million UHD root ticks runs for 500 ms, yet R2b’s capture and termination reason can still match. Put a scheduled Stop between 100 and 500 ms and assert the requested horizon wins. `test-plan.md:33–37,69–70`, `lib.rs:277,410–420,583`, `authority.rs:395`
5. **R4 needs a mixed order and input error.** `hello → connect → run` with a correctly framed body whose sizes disagree `→ status → finish`. If sizes are checked before mode, the new terminal sizes error kills the Session. R4 and R5a can both pass with that ordering. Assert nonterminal `protocol` and the original Session ID. Also send the same sizes mismatch on an idle connection and assert `Exit::Replied`. `test-plan.md:38–39`, `plan-decisions.md:4`, `transport.rs:143–147`
6. **R7b/R7c/P12 do not establish that the Run is still driving at EOF or SIGINT.** Metadata can appear during cleanup, and the observer can be descheduled between seeing it and interrupting. A correct Run can then return its ordinary termination. Synchronize at an in-drive gate. P12’s 60 s `faulthandler` can also exit before the separate 60 s poll emits `EZSDR-INFRA:`. Give the watchdog a marked failure path, and compare `manifest["termination"]["reason"]`. `test-plan.md:44–45,58,73`, `sink-capture/src/lib.rs:418,538`, `manifest.rs:230`
7. **P4–P6 miss a cleanup failure before `wait`.** A request raises, then `stdin.close()` raises an `OSError` other than `BrokenPipeError`. Current `Connection.close()` skips `wait()` in that sequence. The original error can be masked, or P4 can pass by swallowing the cleanup error while leaving the child unreaped. Inject the error at the pipe boundary and assert that the child is reaped and the original request exception propagates. `test-plan.md:65–67`, `_client.py:128–142`

#### Minor

- R2a should require a clean `SpecRan` and a recorded writer observation. One open followed by a refusal also leaves the weak reference dead. Make R13 deterministic by placing a directory at `manifest.json`, then read a reported capture after the pathless reply. `test-plan.md:35,52`, `tests/protocol.rs:1315`
- P3 should include `inputs=[({}, "abc")]`, which has a length but fails at byte concatenation. P7 should actually call `pieces()` and check the result. Method identity can reject a correct delegation and leaves the public call unexercised. `test-plan.md:64,68`, `session.py:976,1013`
- Narrow EA-16’s proposed completion wording. A duration **that is reached** ends `Stopped { client }`. Simulation can also complete when it runs out of wakeups. `test-plan.md:130`, `stepping.rs:442`, `design/06-kernel-coordinator.md:393`

#### Mutation rows

- **N122-02 / R5a:** deleting the end requirement can send the valid FakeDevice fixture into an effectively unbounded drive. The watchdog then produces infra, not a kill. Give the pre-open cases an opener that counts and immediately refuses an unexpected open. Use valid durations in the parse cases so the presence check cannot mask N122-01. `test-plan.md:39,83–84`, `lib.rs:410–423`, `mutate.py:29–45`
- **N122-05a / R2a:** leaking the catalogue’s bundle mutates Session and child assembly too, and proves permanent retention rather than top-level reply ordering. Target a top-level owner retained through the reply. **N122-05b** has no killer until R5b reaches the branch. **N122-06b** has no demonstrated carrier. R11 covers the decision function only. `test-plan.md:88–91`, `catalogue.rs:205`, `coordinator/mod.rs:615`
- **Existing rows:** C89-2-12/-18 mutate Session `finish` only. Sharing the child drive does not guard a new top-level finish/removal order. Keep N73S3-12 on the child’s store argument, where `live.store` is in scope. A common assembly call would broaden that row or put the replacement out of scope. `test-plan.md:54,126`, `plan/maintenance/tools/mutations.json:16868,16900,38041`

#### C1–C9 and decisions

- **C1:** sound to check root fit after obtaining the Authority. R5b’s fixture is wrong. **C2/C3:** agree. Test `hello → read → run` to show the decided idle `not_found` leaves the server eligible to start. **C4:** agree on ordinary `Ended` and surfacing other errors. Treat the wiring as unverified by R11. `test-plan.md:16–19`, `plan-decisions.md:2–3,6`, `stepping.rs:519,600`
- **C5/C6:** agree on independent mode state and shared profile precedence. Load and parse a configured default before creating the directory. The built-in profile needs the directory for its Sink path. Define the directory decision in terms of the pre-open checks it covers. Update existing `assert_no_run` callers if those refusals now leave `dir == None`. `test-plan.md:20–21,113`, `plan-decisions.md:5`, `lib.rs:273–284`, `catalogue.rs:282`, `tests/protocol.rs:488,599`
- **C7:** sticky registration is correct once the handler reaches `Watch::add`. It cannot cancel an open or arm already in progress. **C8:** revise as above. **C9:** agree for decoded start attempts and preserve the order exception. State explicitly that frame-decode errors retain EA-5 recovery. The handler’s terminal-refusal rule begins after decoding. `watch.rs:55`, `transport.rs:127–148`, `test-plan.md:22–24`, `plan-decisions.md:4`
## recheck-plan-opus.md

## #122 test plan rev. 2 — re-check (Opus, read only, work/n122 @ a380f339)

**Verdict: two new majors, both small to fix before S1/S2 start. All seven of Sol's majors are closed except where noted below.** Nothing was built or run.

My own scenarios, written before I read the plan: (a) a check moved before the open disagrees with the post-open count; (b) a fit refusal keeps the bundle alive past the reply; (c) `profile=None` ignores the configured default, or `ns` is read as root ticks; (d) sizes are checked before the order rule and kill a live Session; (e) the departure is observed after the drive returned; (f) `Connection.close()` skips `wait()` when `stdin.close()` raises, or the cleanup error masks the request error; (g) a boundary or "not refused" case that actually drives forever. The plan covers (a)–(f); (g) and part of (f) are the two new majors.

### Sol's findings and the dispositions
- **M1: closed. R5b/R5c are a new major (N1).** R5c assembles on code: a UHD binding that is not the Authority goes to `providers` with no `DeviceAuthority` (`catalogue.rs:209-212`). The fit check comes after `assemble` (`lib.rs:400-408` pattern). N122-05b's carrier is real.
- **M2: closed.** Selector, `devices` and `layout` are already pure and come before `open_devices` (`catalogue.rs:179-187`). C8 names one counting function. Its "count duplicated in the server" wrong case can only be caught by review, not by R8b. That is acceptable.
- **M3: closed.** R2b: `receive_spec` is 1 MS/s with an initial `rec` capture (`tests/protocol.rs:343-355`). The plan clears it and selects by id.
- **M4: closed, with one minor (m1).** R15 is right on code. The Stop at 300 000 samples is 300 ms; ns read as ticks is 500 ms at 200 MHz; correct code ends at 100 ms with `Stopped{Client}`.
- **M5: closed.** R4(c) and R4(d) pin order-before-sizes and that the error is terminal only on an idle connection.
- **M6: closed.** R7b/R7c: the signal is added right before `run_until_end` (`lib.rs:422-423`). `Watch::add` is sticky, so a fire after `len()==1` always ends the Run. A Run of 3.6·10¹² ns / 10¹⁵ ns cannot end by itself. P12 likewise. The reason is compared, and a marked Timer replaces `faulthandler`. P12's `returncode == 0` holds: a reply to the closed stdout ends with BrokenPipe, which gives status 0 (`main.rs:86`).
- **M7: P13(1) and P6 close it. P13(2) is a new major (N2).**
- **Minors** (R2a, R13 deterministic, P3, P7, the EA-16 wording): closed.
- **Rows** N122-01/-02, -05a (gap accepted by the orchestrator), -05b, -06b (unreachable, reported), -14 (conditional), C89-2-12/-18, N73S3-12: closed.
- **C2** (R4c), **C5/C6** (the `assert_no_run` helper is tolerant; this is no weaker, since today's helper asserts only that no `manifest.json` was written, `tests/protocol.rs:487-490`), **C9** (R4b): closed.

### New majors
- **N1. R5b's boundary case hangs on correct code.** The sequence: `hello → run{receive_spec(1000), duration_ns = i64::MAX as u64/2}` on the default (Mock) profile.
  - Correct code passes `fits` and drives the Mock for about 4.6·10¹⁸ virtual ns. The Mock streams with no end; R7c relies on exactly that.
  - Outcome: no reply. After 120 s the watchdog writes `EZSDR-INFRA:` and aborts.
  - The child twin avoided this with `json!({})`, which the child refused only after `fits` (`tests/protocol.rs:1502-1506`). For `run` the Spec parse precedes `fits`, so that trick gives a different message.
  - Fix: give the boundary Spec a scheduled `Stop {}` at a small offset of `radio`, and assert `SpecRan` with `Completed{}`. This also shows that `t0 + i64::MAX/2` does not overflow.
- **N2. P13(2) passes on today's `Connection.close`.** The sequence: an `_Interrupting` interrupt on `stdout.readline` → `call` → `_abandon()`.
  - `_abandon()` closes stdin through the wrapper and swallows its `OSError` (`_client.py:117-125`). The wrapper's `closed` delegates to the real pipe (`test_easy_api.py:1965-1970`), so it now reads `True`.
  - `Connection.close()` then skips `stdin.close()` and reaches `wait()` (`_client.py:128-136`), whether or not the fix is in.
  - Outcome: the test is green on the defect it claims to pin.
  - Fix: drive it through a reply that is not an abandon, for example a refusal (a Spec with no `duration` and no `Stop`). A `ServerError` reply leaves stdin open (`_raise` comes after the `try`, `_client.py:112-114`). Then assert that the `ServerError` propagates, not the `OSError`, and that `returncode == 0`.

### Minor
- **m1. R14's "extra `sim.seed`".** If it is put in `bindings.sim.selector`, `SE-9: selector must be empty` refuses the run (`ezsdr-sim-engine/src/lib.rs:146-147`). It must be the environment section `sim.seed` (`ezsdr-sim/src/lib.rs:24`). Say so in R14.
- **m2. Row N122-P1's shape `except BaseException: connection.close(); raise` contradicts P6/M7.** P6 and M7 require that an `OSError` from `close` does not mask the original exception, so the handler suppresses the cleanup error. Re-anchor P1 on the real handler, and add a row for the suppression (killer P6's `OSError` case).
- **m3. N122-18's replacement `ns as i64` does not type-check.** `ticks` returns `Option<i64>`, so the replacement must be `Some(ns as i64)`. The row is shared with the child drive. On a 1 GHz root it is equivalent; only R15 on the FakeDevice kills it.
- **m4. N122-08 and N122-16 may be one call.** Both are "the pre-open call in `connect` → `Ok(())`", both killed by R8b. Either name two distinct checks (the structure of `initial` versus the counts) or merge them into one row.

Not checked: whether `Server` is `Send` for R7b's thread (existing watch tests suggest it is), and R8b's `FakeConfig` front-end case (the plan already marks it droppable).

## recheck-plan-terra.md

**The amendment needs two corrections before its tests can reliably re-check the reviewed behavior:** the departure tests still lack a held in-drive gate, and R10 must give its two input artifacts distinct IDs.

My independent failure scenarios were: a document-only error opens hardware; a fit refusal retains the device; a configured profile or duration loses precedence; a malformed `run` ends an existing Session; departure arrives after the drive has already ended; or a pipe-close error masks the original exception and skips reaping.

- **M1 — closed, subject to fixture validation.** R5b uses the 1 GHz root and R5c separately tests release after an open. The mixed Authority/UHD fixture remains explicitly inferred. Plan, lines 42–43 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:42`)
- **M2 — closed in the plan.** R8b requires zero opens for layout-answerable errors and selector typos, with shared pure checks. The proposed extraction remains to be validated in implementation. Plan, lines 23 and 51 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:23`)
- **M3 — not fully closed.** R2b clears the initial capture. R10 now declares both inputs, but its `waveform_of` recipe gives both the ID `waveform`; distinct hashes with that same ID fail input validation on correct code. Assign distinct IDs before asserting both hashes. Plan (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:53`), fixture helper (`crates/ezsdr-acceptance/src/experiments.rs:114`), validation (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:400`)
- **M4 — closed.** R14 exercises configured default and explicit override; R15 distinguishes the 100 ms horizon from 100 million UHD ticks. Plan, lines 57–58 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:57`)
- **M5 — closed.** R4 checks mismatched sizes on both a live Session and an idle connection, including the original Session ID and wire exit. Plan (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:38`)
- **M6 — not closed.** `watch.len() == 1` observes registration but does not hold the drive; the observer can be descheduled before firing. A long *virtual* duration also does not prove a simulated Run stays live: simulation can complete when wakeups run out. P12 still uses metadata and the same assumption. Sequence: register → drive completes or removes its signal → observer fires; correct code can yield `Completed` or a marked timeout instead of `client_disconnect`. Use a gate that blocks inside the drive until the departure is sent, including a process-visible gate for P12. The marked watchdog and termination-reason assertions are fixed. Plan, lines 47–48 and 79 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:47`), simulation loop (`crates/ezsdr-kernel/src/coordinator/stepping.rs:442`)
- **M7 — closed.** P13 injects the pipe-boundary error and checks reaping; P6 checks preservation of the original exception. Plan, lines 73 and 80 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:73`)

The adopted minor findings are closed in R2a, R13, P3, P7 and the narrowed EA-16 wording. The row dispositions are recorded, including the orchestrator’s accepted N122-05a limitation and N122-06b’s unreachability candidate; their final anchors and killers remain dependent on implementation. C2/C5/C6/C9 are incorporated. Plan, lines 90–110 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:90`)

**Minor:** the risk note still describes R10 as an unreferenced-input test, although the amended test declares both inputs. Plan (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:156`)

This was read-only; no builds, formatting, or mutation tools were run.
## review-s1-opus.md

## #122 S1 sub-step review (Opus, read only), diff a380f339..05c96a54 (`work/n122`)

Own scenarios, written before the plan: (1) refused `connect`/`run` keeps serving; (2) order error exits and kills a live Session; (3) a device still held at `spec_ran`; (4) `read` before/after a Run; (5) a Run left un-watched or the signal outliving `finish`; (6) `initial` counts from the pure layout disagreeing with the Provider's stream capabilities (Mock, UHD); (7) a selector typo or bad `initial` reaching `open_device`; (8) the drive's `Err` swallowed, or `Ended` made an error; (9) explicit profile with a `feed`; (10) child Runs changed by the shared helpers; (11) `run` with a body refused; (12) ns read as ticks.
Each was checked against the code; none is a Major. `rules.py --base a380f339`: 0 problems.

### Major
None.

### Minor
1. **EA-5 text is wrong for `run_child`.** `design/16-easy-api.md:181`: "`refused` (a `connect`, `run` or `run_child` … ; the server then exits, EA-10c)". A refused `run_child` does not end the server (`lib.rs:177-179` returns `self.run_child(...)` unwrapped; only `Connect`/`Run` go through `ends_on_error`, `lib.rs:160-167`). Say "a `connect` or `run` refusal then ends the server (EA-10c)".
2. **The child's new drive-error behaviour is written in EA-14a, not in EA-14** (DA-1: one topic once). `design/16-easy-api.md:222` "a child's drive (EA-14) answers likewise", while EA-14 (`:218`) still says the reply carries the parent's entry. The change itself (`lib.rs:419-434`: after the child's Manifest is written and `readable` extended, an error reply replaces `ran`, losing `entry`/`path`) is unreachable with in-tree Authorities (C4: the horizon is on T0's root; `stepping.rs:600-608`) and has no test. Move the sentence to EA-14 (or drop the child half and keep `let _ =`-equivalent behaviour for the child); either way it needs an orchestrator decision since it changes `run_child`, listed as "must not change".
3. **Pre-directory claim overreaches.** `lib.rs:336` doc: "What the request and its documents alone answer is refused before the Session directory is made or any device opens". A selector typo, a bad `record_rows_per_kind`, a layout error and the fit check are refused in `assemble`/`require_a_fit` *after* `session_dir()` (`lib.rs:356-371`), so a `run` with a selector typo leaves an empty `session-<pid>-<n>`. EA-14a (`design:222`) words it correctly (only parse + end rule precede the directory); fix the comment. Same over-breadth in EA-10c (`design:220`): "What the bindings' documents answer is refused before any device opens" — selector *values* (`clock_source: 3`, `block_len: "x"`, front-end names) are still checked in `UhdRadio::from_binding` after the open (`provider/mod.rs:~284ff`). Narrow it to "the counts and selector keys".
4. **An explicit profile with a `feed` opens the device first.** SB-22g is only enforced at Validate (`ezsdr-kernel/src/plan/validation.rs:223`), after `assemble` opened it; `run{spec, profile: <a Session profile with rec.feed>}` on an X310 claims the device for seconds and answers `spec_ran` with a `Failed` Manifest. Consistent with EA-14a ("used as written") and the decided scope (parse + end rule), but it is the most likely user mistake once S2 passes `profile=` through; recommend a pre-open `refused` for any binding with `feed` (one line over `profile.bindings`), or a KL/EA-16 sentence in S2/S3. Orchestrator's call.
5. **Rows.** N122-17 is byte-identical to V08 (`plan/phase7/tools/mutations.json:399-407`, same `old`/`new` on the now-shared `named_profile`): one mutant run twice; keep one (filters differ only). N122-20 (`"kill": "bound"`, filter `ends_it_as_client_disconnect`) kills by a timed-out gate; `tests/watch.rs` `ea_15_a_spec_run_after_the_input_ended_…` kills the same mutant by a plain assertion (pre-fired watch → `Stopped{Client}` ≠ `client_disconnect`), so retarget it (`test_bin: watch`) and drop the bound. N122-04a's `old` carries the unrelated `self.readable.extend(...)` statement; `self.ran = true;` alone is unique (`grep -c` = 1).
6. **N122-08 killer by reading only "likely".** Mutant makes the Mock count `u32::MAX`; `ea_10_a_request_the_layout_cannot_meet_is_refused_before_any_run` (`tests/protocol.rs:571`) then sees the Mock's own coerce reject (`ezsdr-radio/src/channels.rs:579`, same "RM-4: no such channel c2" text) — killed only because that happens in the pipeline (Run Failed → `ended`, a Manifest → `assert_no_run`/kind `Refused` fail). Confirm with the running `mutate-s1.log`; if it survives, assert `opens`-free provenance (message prefix of `initial.rs:123` vs coerce) instead.

### Notes (verified)
- N122-14/R7d: correctly not delivered. The top-level Run has no finish/removal site of its own: the signal lives in `drive`'s `watched` (`lib.rs:444-446`), dropped by `unwatched` (and by `Drop for Watched`, `watch.rs:~95`) before `drive` returns, and `run.finish()` runs after (`lib.rs:377-378`); `remove` waits for a fire in progress under the watch lock (`watch.rs:39-47, 67-73`). No mutant can reorder it inside the shared drive; Session `finish` keeps C89-2-12/-18.
- M1 holds structurally: `finish(mut self)` consumes the handle (`coordinator/mod.rs:615`) before the reply is built; R2a/R5c/R8b observe the `Weak` at the reply's first byte.
- `read` now precedes the `live` arm (`lib.rs:168`); idle `read` is `not_found` (decided C2). N122-10 is single-site and coarse (it breaks every `read`), still killed by R9; acceptable.
- Mock counts (`mock-radio/src/lib.rs:490`, `profile.rs:56`) and UHD `Layout::counts` (`ezsdr-radio/src/channels.rs:~68`, pinned by `rm_04_a_layout_s_counts…`) replace the capability count of `initial.rs` (removed `:103-109`); Mock equality with its stream capabilities is INFERRED (same `description`), boundary pinned by the existing test's last-stream connect.
- Existing tests that keep calling `connect` on one `Server` after an exiting refusal (`protocol.rs:571-608`, the name tests) now test a state the binary never reaches; still valid for `expand`, no change needed.
- Python: the client never sends `run`; `connect()` closes on any exception (`python/ezsdr/session.py:~1207-1210`), so #132's exit is absorbed. The full-suite failure of `test_ea_16_ctrl_c_to_the_client_group_does_not_kill_the_server` was not re-run here (no build); implementer's claim that it fails on a380f339 too is unverified.
- Scope vs plan: all R1–R15 present except R7d (justified) and R8b's front-end case (plan allowed dropping it); R4c, R6b, R13 present. Not checked: nothing built or run; mutation results pending.

## review-s1-terra.md

**Major**

- **EOF can be lost before the Run ends.** Sequence: a duration-limited `run` reaches its horizon while still live → `drive` removes its disconnect signal → input ends → `finish()` stops the Run as `client`. The Manifest can therefore say `Stopped { client }` even though input ended before the Run was finished. `run_until_end` can return `Ok` with a live Run; the top-level handler finishes only after the watch has been removed. See stepping.rs (`crates/ezsdr-kernel/src/coordinator/stepping.rs:599`), lib.rs (`crates/ezsdr-server/src/lib.rs:479`), and lib.rs (`crates/ezsdr-server/src/lib.rs:744`).
- **N122-20 cannot establish the claimed kill.** With its signal-registration mutation, the named protocol tests wait for `watch.len() == 1`; their timeout emits `EZSDR-INFRA`, so the mutation runner must classify the result as an error, not a kill. The tests also poll rather than block at the in-drive gate required by the re-check disposition; a descheduled observer can miss the window. See mutations.json (`plan/maintenance/tools/mutations.json:39129`), spec_run.rs (`crates/ezsdr-server/tests/protocol/spec_run.rs:424`), and recheck-plan-dispositions.md (`~/.cache/ezsdr-fixes/2026-12-04-n122/recheck-plan-dispositions.md:6`).
- **The requested finish/removal ordering check is missing.** The top-level Run does have its own relevant ordering: shared `drive` removes its watch before the caller finishes the top-level handle. Sharing the drive with children does not make this the Session `finish` site covered by the existing rows. R7d and N122-14 were conditional on that ordering site and were not delivered; a gated contention test should cover it. See lib.rs (`crates/ezsdr-server/src/lib.rs:744`), lib.rs (`crates/ezsdr-server/src/lib.rs:479`), and test-plan.md (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:49`).

**Minor**

- EA-5 now says a `run_child` refusal causes the server to exit, but `run_child` returns its refusal without `ends_on_error`; this misstates unchanged Session behavior. See 16-easy-api.md (`design/16-easy-api.md:51`) and lib.rs (`crates/ezsdr-server/src/lib.rs:392`).
- The new EA-10c and EA-14a combine several topics and implementation details into long rules, contrary to the requested DA-1 format. See 16-easy-api.md (`design/16-easy-api.md:99`).
- The malformed-Spec cases use no explicit FakeDevice profile, so their zero-opens assertion does not independently demonstrate that a malformed Spec avoids opening a device. N122-01 can still fail the test because it creates the directory first. See spec_run.rs (`crates/ezsdr-server/tests/protocol/spec_run.rs:316`) and spec_run.rs (`crates/ezsdr-server/tests/protocol/spec_run.rs:343`).
- N122-10 replaces `read` with an unconditional protocol error. Its test catches that broad failure, but the row does not model moving `read` back behind the live-Session check as planned. See mutations.json (`plan/maintenance/tools/mutations.json:39049`) and test-plan.md (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:102`).

**Notes**

- The shared drive now surfaces non-`Ended` errors for child Runs too; the top-level handler consumes `finish(self)` before replying. See lib.rs (`crates/ezsdr-server/src/lib.rs:419`) and mod.rs (`crates/ezsdr-kernel/src/coordinator/mod.rs:615`).
- This was a read-only review. I did not run builds, tests, or mutation tools. I have not independently verified the reported Python suite failure or established kills for every remaining N122 row; the absence of a first-fail run remains a validation limitation.
## review-s2-opus.md

## #122 S2 sub-step review (Opus, read-only), abd1faaf vs dd2f2511

Own scenarios first (written before the plan): argument error after the spawn; KeyboardInterrupt in `call` / in `hello` / in the
cleanup wait; `stdin.close()` raising a non-BrokenPipe `OSError` on the refusal path (stdin still open) and after `_abandon`; a
cleanup error masking the request's; a finalizer that holds the result (never collected) or closes twice; reads on a closed
result; the hint on a non-claim refusal or a `protocol` error; a child `RunResult` that now closes something; the default
(configured) profile's feeds hit by the new pre-open SB-22g check; `Session._call`'s `_now` update lost when readers move.
Each is handled by the code or pinned by a test (below). Ran `test_run` (14 OK) and the whole suite (183; only the copy-path
fixture `names.json` errors, an artefact of the copy) in a scratch copy against the worktree's binary.

### Major
None.

### Minor
1. EA-16 contradicts EA-14a on a drive error. `design/16-easy-api.md:158` says "A Run that ends badly after it exists is a
   `RunResult` … not an exception", but EA-14a (`:101`) makes "an error of the drive other than the Run's end … the reply's
   error", and `lib.rs:490-496` returns `failure` after writing the Manifest, so `session.py:1238-1245` raises `ServerError`
   (Manifest on disk, no `RunResult`). Sequence: drive returns a non-`Ended` error → `run()` raises. Unreachable in-tree today
   (N122-06b), so text only: add "except an error of the drive (EA-14a), raised as `ServerError`" or drop the absolute claim.
2. `Session.run`'s table row is stale: `design/16-easy-api.md:136` still lists only `entry, manifest, path, termination,
   capture`; the child result now also has `read`, `pieces`, `close`/`with` (no-op) (`session.py:791-818`). The change is
   sound (child artifacts are readable through the Session, EA-14; `close` does nothing when `_finalizer is None`,
   `session.py:811-812`), but the row should say so (DA-1: one place).
3. EA-16's *Test:* line (`:159`) omits the tests that pin three of its sentences: "after its server has exited"
   (`RunReal.test_a_refusal_ends_the_server_before_it_raises`), "a `duration` that is reached ends `Stopped { client }`" and
   the round trip (`RunReal.test_a_spec_run_and_its_capture_on_the_default_profile`), "its collection"
   (`RunReal.test_a_dropped_result_ends_its_server`); also P2 and P9. Name them.
4. Duplicated request build (maintainability, AGENTS §9 item 1): `session.py:1066-1073` (`Session.run`) and `:1231-1237`
   (`ezsdr.run`) build `inputs` sizes, `profile`, `duration_ns` and the body identically; P2 exists only to keep the two
   roundings equal. A shared `_run_request(op, spec, profile, inputs, duration) -> (request, body)` removes the copy and P2's
   reason; what must change together today: the `_count` bound and the pair handling.

### Notes
- Rows by reading (all 11 also killed in `mutate-s2.log`): N122-P1 → P6's event log lacks "closed" (`test_run.py:221`);
  P1b → P6's `OSError` closing replaces the request error (`:220`); P2 → P4's `del`/`gc` count (`:172-174`); P3a → P5's
  EA-14 case expects no hint (`:210`); P3b → P5's `endswith(HINT)` (`:208`); P4 → P3's `assert_not_called` (`:143`);
  P5 → P4's `with` (`:163-165`); P6 → P13(1)'s `wait.assert_called_once_with` (`:271`); N122-21 → the feed case reaches the
  counting opener (`spec_run.rs:323`, `opens.count()==0` at `:351`; `uhd_profile` carries a feed, `protocol.rs:1550`).
- P-tests match the plan; P13(2) is triggered by a refusal (N2 adopted, `test_run.py:354-357`); P12 gates on metadata with a
  Spec that cannot end by itself and asserts `client_disconnect` only; bounded waits write `EZSDR-INFRA:` before exiting
  (`test_run.py:51-78, 375`). No wall-clock oracle.
- `_Readers` docstrings now serve `RunResult` too but still say "the Session stays" / "read its bytes with Session.read"
  (`session.py:704, 737`).
- The server's SB-22g pre-open predicate and message copy the Kernel's (`lib.rs:461-462` vs `validation.rs:230`). Acceptable
  (the Kernel check runs after the open); they must change together. `fn run`'s doc comment (`lib.rs:440`) omits the feed check.
- `RunResult.close` "never raises" (`session.py:809`, EA-16 table) holds for `Exception` only: a second Ctrl-C during the 30 s
  wait propagates from `_close_quietly` (`session.py:766-771`). Reasonable; no change asked.
- `Connection.close` (`_client.py:128-139`): `finally` wait is right; a `_wait` exception replaces the `OSError`, as intended.
  `Session.close` keeps its behaviour (it propagates the same error, now after the wait).
- `connect` and `Session.run` unchanged in behaviour; `Session._call` still overrides `_Readers._call`, so `_now` updates on reads.

## review-s2-terra.md

**Major**

- **An interruption during cleanup can escape before the server exits.** Start a long `ezsdr.run`, interrupt its request, then interrupt again while `Connection.close()` is in `wait()`. The second `KeyboardInterrupt` escapes, `_wait()` closes stdout without reaping the process, and the original exception is replaced. The finalizer also considers itself called, so a subsequent `close()` will not retry. This violates the exit-before-propagation and never-raises promises. See _client.py:141 (`python/ezsdr/_client.py:141`), session.py:766 (`python/ezsdr/session.py:766`), and session.py:808 (`python/ezsdr/session.py:808`).

- **Some argument errors occur after spawning.** Call `ezsdr.run({"x": object()}, duration=1)` or put NaN in the profile. The server starts and completes `hello`; JSON encoding then raises `TypeError` or `ValueError`. Cleanup follows, but the requested pre-spawn argument-error guarantee has already been broken. P3 covers duration and input construction, not request serialization. See session.py:1231 (`python/ezsdr/session.py:1231`), _client.py:87 (`python/ezsdr/_client.py:87`), and test_run.py:133 (`python/tests/test_run.py:133`).

**Minor**

- P7 checks each piece’s start, length and invalid marks, but **does not check its sample values**, although the plan says it does. A `pieces()` implementation returning wrong samples of the right length can pass. See test_run.py:253 (`python/tests/test_run.py:253`) and test-plan.md:74 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:74`).
- EA-16 says interrupted-run captures stay under `runs_dir`; an explicit profile’s Sink `dir` can place them elsewhere. Its earlier table correctly describes that location as the profile’s Sink `dir`. See design/16-easy-api.md:137 (`design/16-easy-api.md:137`) and design/16-easy-api.md:158 (`design/16-easy-api.md:158`).
- A child result’s `read` and `pieces` use the parent Session’s reader, so they can read **any artifact the Session serves**, despite `RunResult.read` describing artifacts of “this Run.” Its `close()` and `with` deliberately leave the Session open; that ownership choice is sound but should be documented alongside the expanded child API. See session.py:791 (`python/ezsdr/session.py:791`), session.py:808 (`python/ezsdr/session.py:808`), and session.py:1074 (`python/ezsdr/session.py:1074`).

**Notes**

- P1–P13 are present; apart from P7’s sample-value gap, their stated observations match the amended plan. P12’s polling timeout and watchdog carry `EZSDR-INFRA:` markers. See test_run.py:51 (`python/tests/test_run.py:51`) and test_run.py:360 (`python/tests/test_run.py:360`).
- By inspection, each N122-P row and N122-21 is killed by its named test. The feed test observes both the SB-22g message and zero opens. See mutations.json:39119 (`plan/maintenance/tools/mutations.json:39119`) and spec_run.rs:310 (`crates/ezsdr-server/tests/protocol/spec_run.rs:310`).
- `_Readers` moves the existing Session reader implementations into one shared location; I found no reader duplication or changed `Session.run` request construction in the diff. Existing Python tests were inspected, not run, in this read-only review. See session.py:696 (`python/ezsdr/session.py:696`) and session.py:1057 (`python/ezsdr/session.py:1057`).
## sol-code.md

**Hold #122/#132 for four major findings.**

### Major

1. **A Spec Run can start a stream after the client has disconnected.** Send `hello → run` with a valid UHD receive Spec. Block the opener, close stdin, then let the opener succeed. The Kernel runs `prepare`, `arm`, and `start` and issues `rx_start` before the server registers the disconnect signal. The Manifest can still say `client_disconnect`, hiding the post-EOF start. The plan accepts an open that cannot be cancelled. This sequence shows that startup still proceeds after that open succeeds. The tests check the termination after a sticky or in-drive notification and leave the device-call ordering untested. Server startup (`crates/ezsdr-server/src/lib.rs:479`), watch registration (`crates/ezsdr-server/src/lib.rs:745`), UHD start (`crates/ezsdr-radio-uhd/src/provider/mod.rs:799`), plan C7 (`~/.cache/ezsdr-fixes/2026-12-04-n122/test-plan.md:22`), sticky-watch test (`crates/ezsdr-server/tests/watch.rs:236`).

2. **A native device loss breaks the release-before-reply promise.** Start a UHD Spec Run, lose the device during the Run, and retain the returned `RunResult`. UHD puts the native handle and streamers in its process-wide `KEPT` list. The server still replies and stays alive to serve reads, so the native handle remains open when `ezsdr.run` returns. This is observable through the kept-handle count. Whether an immediate second process gets a claim refusal remains unverified. Qualify the promise or change the loss path. The release tests cover a clean FakeDevice Run and an invalid-rate failure. UHD retention (`crates/ezsdr-radio-uhd/src/uhd.rs:647`), reply (`crates/ezsdr-server/src/lib.rs:491`), EA-16 (`design/16-easy-api.md:137`), release tests (`crates/ezsdr-server/tests/protocol/spec_run.rs:181`), invalid-rate test (`crates/ezsdr-server/tests/protocol/spec_run.rs:414`).

3. **A document-only refusal can still open hardware.** Send `hello → connect` or `hello → run` with an otherwise valid UHD profile and `selector.block_len = 0`. The opener is called once before the Provider returns the `UR-5` refusal. That check needs only the binding. Similarly, an unknown Module bound after the UHD radio can be refused after the radio has been configured. The pre-open tests cover selector spelling and stream bounds and omit both cases. Preflight (`crates/ezsdr-server/src/catalogue.rs:125`), open and construction (`crates/ezsdr-server/src/catalogue.rs:226`), block-length check (`crates/ezsdr-radio-uhd/src/provider/mod.rs:302`), test coverage (`crates/ezsdr-server/tests/protocol/spec_run.rs:509`), #132 disposition (`~/.cache/ezsdr-fixes/2026-12-04-n122/plan-dispositions.md:4`).

4. **One Python interrupt can bypass reaping.** Interrupt `ezsdr.run` immediately after `Connection(...)` returns, before the `try` begins. `KeyboardInterrupt` propagates with zero calls to `close()`. Separately, interrupt the first explicit `result.close()` while it waits on a slow wrapper. It raises and consumes the finalizer, so a second `close()` performs no wait or kill. Read-only mock probes reproduced both paths. The tests cover an interrupt during the Run exchange and an `OSError` during close. Acquisition (`python/ezsdr/session.py:1237`), finalizer (`python/ezsdr/session.py:784`), wait (`python/ezsdr/_client.py:132`), close tests (`python/tests/test_run.py:155`), interrupt test (`python/tests/test_run.py:365`).

### Minor

- EA-10a still places initial-stream refusals after assembly. EA-19 calls `sweep.py` the §54 sweep, whose snippet still uses `sdr.run`. Update both references to match the shipped paths. EA-10a (`design/16-easy-api.md:90`), EA-19 (`design/16-easy-api.md:178`), Vision §54 (`design/vision/09-provenance-validation-and-ownership.md:147`).
- `RunResult.pieces()` tells a top-level caller to use `Session.read` when continuity disagrees with the byte count. The caller has `result.read`. The shared message can simply say `read()`. Reader error (`python/ezsdr/session.py:732`).

### Notes

- The tests cover request ordering, terminal refusals, and artifact filtering. Remaining lifecycle gaps include interrupted `RunResult` reads, child-result close followed by continued Session use, and reopening real hardware while the earlier result remains open. Server coverage (`crates/ezsdr-server/tests/protocol/spec_run.rs:233`), reader coverage (`python/tests/test_run.py:235`), hardware follow-up (`~/.cache/ezsdr-fixes/2026-12-04-n122/design.md:182`).
- The recorded mutation run reports 4,294/4,295 passed. `phase7/G09` is listed as a known survivor. The review was read-only, with no build, mutation run, or bench run. Mutation log (`~/.cache/ezsdr-fixes/2026-12-04-n122/mutate-all.log:8614`), known survivor (`plan/maintenance/tools/known-survivors.txt:3`).
## recheck-code-opus.md

## #122 re-check of the code-review fix (c85270bb), Opus, read only (no build; rows read against mutate-fix.log, 40/40 killed)

### Sol's findings
- **M1 closed.** `abandoned()` after `assemble`, before the Kernel starts anything, in `connect` (lib.rs:321-328) and `run` (lib.rs:483-493); the Assembly is a local, so the device drops before the transport writes the reply. `ea_15_an_input_that_ends_while_the_device_opens_starts_nothing` (spec_run.rs:698) blocks the opener, fires, releases. It fails on the old code (`spec_ran`/`ended`, not "EA-15:"), and its `rx_open`/`rx_start` check reads real FakeDevice call names (device.rs:1596, 1968). Rows 22/23 are killed by it, and 24/25 by the unchanged sticky tests (watch.rs:197, 236). The sticky case keeps its meaning.
- **M2 closed in the text.** EA-14a (design/16:367), the EA-16 table (:381) and the `ezsdr.run` docstring (session.py:1236) qualify the release with UR-29, which says it (design/18:209 UR-5h, :114).
- **M3 closed.** `parse_binding`/`check_binding` (provider/mod.rs:276-330) holds every pre-device check, and `from_binding` uses it. `uhd_layout` calls it (catalogue.rs:134). `channel_counts` refuses an unknown Module (catalogue.rs:150-151). `assemble` checks links before its loop and builds UHD last (catalogue.rs:176-183). Nothing valid is newly refused: `channel_counts` lets through every id `assemble` accepts, and a non-authority sim-engine is still refused by `assemble`, now before the open. Rows 26-29 are killed, and the Sink case is what kills N122-28.
- **M4 (b) closed.** `close()` detaches the finalizer only after `_close_quietly` returns (session.py:811-814), and the second `close()` really waits again: `Connection.close` skips the closed stdin and still calls `_wait`. P7 and P8 are killed by their tests.
- **M4 (a) closed in code, unpinned.** The connection is now created inside the `try` (session.py:1243-1247). The new `test_an_interrupt_while_the_server_starts_reaps_it` (test_run.py:351) interrupts inside `hello`. `Connection.__init__`'s own `except: close()` (_client.py:79-83) reaps that case, and it did so before the fix, so the test passes on the old code. No test or row observes the move, and the statement-boundary window cannot be injected without tracing. Minor: re-word the test's comment to say what it pins (the constructor's own reaping).
- **Minors closed:** EA-10a (:359), EA-19 / §54 (:390, vision 09), the `read()` message (session.py:737).

### New Major
1. **The sticky test is taken after the slow part of `run`, so M1's outcome is still reachable in the binary.** `ended_before` is read at lib.rs:483, after `split_inputs` (lib.rs:446: a copy and a `ContentHash` of every input), the Spec parse, the profile read, `channel_counts` and `mkdir`. The transport never hands over a request whose input had already ended when it was taken (transport.rs:138-141). So `ended_before == true` in the binary means the input ended *after* the take, which contradicts `abandoned()`'s own doc (lib.rs:711, "already ended when the request was taken").
   Sequence: `hello` → `run { tx Spec, UHD profile, inputs:[~1 GB] }`, with the body fully sent. The user presses Ctrl-C while the server is hashing; Python's `_abandon` closes the pipes and the watch fires. `ended_before` is then true, so the device opens, `start_spec_run` makes `rx_open`, `tx_open` and `rx_start` calls, and drive's `watch.add` fires at once. Observable: a stream started after the input ended, and a `client_disconnect` Manifest, which is what Sol's M1 described. EA-15's new sentence (design/16:371) names only "while the device opens" (nothing starts) and "during prepare/arm/start". This pre-open window behaves like the second but is not named. `connect` has the same window, only a few ms long (`mkdir`, profile read, `expand`).
   Fix (one line each): read `ended_before` first thing in `run` and `connect`, before `split_inputs` / `session_dir`. The sticky tests fire before `handle`, so they are unchanged. Rows 22-25 anchor on the check line and still match. A test: a body whose split runs while the watch fires is not easy to make deterministic. Moving the read and giving it a comment is enough. Alternatively, keep the code and name the window in EA-15.

### Minor
- Leftovers (§9 maintainability 4): `uhd_layout` parses the device list and layout twice (`check_binding`, then `devices()` and `layout()`, catalogue.rs:134-136). `assemble`'s separate `record_rows_per_kind` call and its "before the device opens" comment (catalogue.rs:218-220) now repeat a check that `check_binding` already made. `check_binding` could return `Parsed`'s devices and layout instead.
- EA-10c (:365) and EA-14a (:367) still list the pre-open refusals as "the selector keys" and "selector keys or layout". The new changelog row (:398) claims every document-only check (block_len and other values, an unknown Module, a Sink) precedes the open. The rule texts are incomplete, not false.
- _client.py:76: "its input being closed with this process" is inaccurate. A lost `Popen` closes the pipe when it is collected, which under refcounting is at once, so the server ends then, not only when the Python process exits.

No test was found that fails on correct code. No new row that its named test fails to kill (22-29, P7, P8 are all killed in mutate-fix.log, and each by its named test on reading).

## recheck-code-terra.md

**Hold: Sol Major 4 is not fully closed.** The connection-acquisition interrupt window remains, and its new test does not exercise that window.

- **Major 1 — closed for the specified open sequence.** Both paths check the watch after assembly and before starting; an already-fired watch retains its sticky behavior. The blocked-opener test observes no RX open/start and device release. server (`crates/ezsdr-server/src/lib.rs:321`), test (`crates/ezsdr-server/tests/protocol/spec_run.rs:699`), sticky tests (`crates/ezsdr-server/tests/watch.rs:197`).
- **Major 2 — closed by qualification.** EA-14a, EA-16 and the Python docstring now identify the lost-device exception and tell the caller to close the result. EA-14a (`design/16-easy-api.md:101`), EA-16 (`design/16-easy-api.md:139`).
- **Major 3 — closed.** The Provider shares document parsing with preflight; unknown Modules are refused, other bindings and links are built before UHD, and the tests check zero opens. I found no new refusal of a valid binding in the changed parsing. Provider (`crates/ezsdr-radio-uhd/src/provider/mod.rs:276`), catalogue (`crates/ezsdr-server/src/catalogue.rs:135`), test (`crates/ezsdr-server/tests/protocol/spec_run.rs:561`).
- **Major 4 — not closed.** The interrupted `RunResult.close()` path is fixed, but an interrupt after `Connection(...)` returns and before its result is stored in `connection` still reaches the handler with `connection is None`; the server is not explicitly reaped. Moving the call inside `try` does not make assignment atomic. run (`python/ezsdr/session.py:1241`), close (`python/ezsdr/session.py:809`).
- **Minor: EA-10a and EA-19 — closed.** The initial-stream ordering and the distinction between the sweep’s forms are stated. spec (`design/16-easy-api.md:90`).
- **Minor: reader message — closed.** It now says `read()`. session.py (`python/ezsdr/session.py:734`).

**New Major — the acquisition test passes on the old faulty code.** It raises inside `Connection.__init__`’s `hello`, where the constructor already catches the exception and closes the child; it never injects an interrupt after the constructor returns. Thus it cannot establish the claimed fix for Sol’s sequence. test (`python/tests/test_run.py:351`), constructor (`python/ezsdr/_client.py:77`).

**Minor — residual-window wording is too absolute.** EA-15 says an input ending during prepare, arm or start ends the Run as `client_disconnect`; those stages can instead fail before a running Run exists. Qualify the statement for a successful startup. EA-15 (`design/16-easy-api.md:104`).

By reading the named tests and changes, I found no additional surviving row among N122-22–29 or N122-P7/P8. No builds or mutation tools were run.

## recheck2-terra.md

**Major:** None found.

**Minor:**

- N8B2B-14 and N8B4E-11 now suppress the parser’s refusal everywhere, including after open. Their named tests can fail on a missing or different refusal before reaching the trace assertion, so the rows no longer specifically establish the original **before-open ordering** intent. mutations.json (`plan/maintenance/tools/mutations.json:32621`), mutations.json (`plan/maintenance/tools/mutations.json:36896`), protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2242`)
- Parsing is consolidated within each `uhd_layout` call, but a valid `connect` or explicit-profile `run` still parses the binding once for counts and again during assembly, then `from_binding` parses it after open. Thus “once per request” in the disposition is not achieved. lib.rs (`crates/ezsdr-server/src/lib.rs:311`), catalogue.rs (`crates/ezsdr-server/src/catalogue.rs:210`), mod.rs (`crates/ezsdr-radio-uhd/src/provider/mod.rs:322`)
- EA-10c says a serial is checked after open, but multi-device discovery also checks serial identity and duplicates before open. 16-easy-api.md (`design/16-easy-api.md:99`), catalogue.rs (`crates/ezsdr-server/src/catalogue.rs:218`)

The first-statement snapshots preserve the sticky case; the removed `record_rows_per_kind` check remains covered by the pre-open parser. By inspection, N106-35, N122-15 and N122-26 still fail their named tests for their intended faults. The other two rows also appear killed, with the ordering limitation above. No builds or mutation tools were run.