# #122 — adversarial design review of direction B (`ezsdr.run`)

Reviewer: Fable 5.2 (`claude-fable-5-2`), AGENTS §9 step 0, read only, 2026-12-04. Reviewed: `design.md` in this directory (base main `a283d22f`).
Code read before the draft's §4–§9: `crates/ezsdr-server/src/{lib,main,transport,watch,protocol}.rs`, `catalogue.rs` (assemble, default profile),
`crates/ezsdr-kernel/src/coordinator/{mod,pipeline,stepping,ending}.rs`, `main:python/ezsdr/{_client,session}.py`, `main:design/16-easy-api.md`
(EA-1, 7e, 13, 14, 15, 19), `main:KNOWN_LIMITATIONS.md` (KL-2, 24, 49), UHD v4.10.0.0 `x300_claim.cpp`, `x300_impl.cpp`, `lib/utils/tasks.cpp`
(fetched with `gh api repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0`). Every claim below is VERIFIED (path:line) or INFERRED.

**Verdict.** B is the right direction and needs no Kernel change (agree with D1). The draft is sound on the Kernel side. Its weak side is the
server/Python lifetime: it makes the user responsible for releasing the device through an object called a *result*, on evidence the draft itself
marks INFERRED (E11), and it carries four pieces of server scope that nothing needs. Two majors, eight minors, notes. A leaner B is in §4.

## 1. My failure scenarios (written before the draft's §4–§9)

| # | Sequence | What I expected to go wrong | Outcome after reading |
|---|---|---|---|
| F1 | `r1 = ezsdr.run(s)` (no `with`), then `r2 = ezsdr.run(s)` on one X310 | r1's server still holds the claim | **Major M1** |
| F2 | `run` with a Spec that does not parse, X310 profile | The device is opened (seconds, time set) before the refusal; a retry opens twice in one process | **Major M2** |
| F3 | Ctrl-C at minute 50 of `duration=3600`, over ssh | No result, no directory name, captures unreachable through the protocol | Minor m1 |
| F4 | Ctrl-C, then `ezsdr.run` again at once | Races the first server's cleanup for the claim | Minor m2 |
| F5 | Spec with a scheduled `Stop {}` and no `duration`, device-paced | Horizon is tick `i64::MAX`; never run on a device-paced Run | Minor m3 |
| F6 | Sweep of N runs with a fixed Sink `dir` (`EZSDR_PROFILE`) | Capture file names collide across processes | No defect: the name carries the RunId, which has pid and wall-clock ns (`crates/ezsdr-kernel/src/id.rs:365-370`, `crates/ezsdr-sink-capture/src/lib.rs:363-367`, `create_new`). Files accumulate (note n4) |
| F7 | Device lost mid-run, cable back, next run | The kept device keeps the claim | Minor m6: the draft's statement is unverified and probably wrong for a link loss |
| F8 | `ezsdr.run` on Mock against `sdr.run` on Mock | Different seed, profile or termination | Parity holds: both derive the default profile through `without_feeds` (`lib.rs:652-662`), both end a `duration` Run through `finish` as `Stopped { client }` (`ending.rs:202-206`, `pipeline.rs:1123-1124`). Note n2 |
| F9 | Where are the events of a hardware Spec Run (overflow, late command)? | Lost, since there is no `events` request | No defect: the Manifest carries `events.delivered` (`crates/ezsdr-kernel/src/manifest.rs:199-205`) |
| F10 | Input ends mid-run | Manifest not written, radios keep transmitting | No defect: the watch fires the disconnect signal (`watch.rs`, `mod.rs:591-604`), the handler returns and writes; a reply that cannot be written is `BrokenPipe` → exit 0 (`main.rs:86`) |
| F11 | ssh wrapper, `close()` kills after 30 s | It kills ssh, not the remote server, which lives up to the 60 s fail-stop (`main.rs:18`) | Note n3 |
| F12 | A one-hour Run sends nothing over ssh until `ran` | An idle ssh or NAT drop ends the Run as `client_disconnect` | Note n3 |

## 2. Major findings

### M1. The device's release is put on the user's `close()` of a *result*, and the fact it rests on is INFERRED

The draft: "The result owns its server until `close()` … so that the next `ezsdr.run` can claim the device" (§2), with E11 ("a clean Run's end
releases the device in the server") INFERRED and "In B, the server's exit at `close()` settles it either way". So the design is correct only when
the user closes. A result is not something users expect to close; the natural notebook and sweep forms do not.

Sequence A (always, if E11 is false; else when UR-16 leaves a detached thread that keeps its device reference, `design/18-uhd-radio.md:320-321`):
```
r1 = ezsdr.run(spec, duration=1)        # X310, ends normally; r1 is kept to plot later
r2 = ezsdr.run(spec2, duration=1)       # ServerError refused: "Failed to claim device" (x300_impl.cpp:255-256)
```
Wrong outcome: the refusal names UHD's claim and says nothing about r1; the holder is the user's own idle result. Under E1 the claimer of a live
device object renews every second (`x300_claim.cpp:20-24`, `x300_impl.cpp:258-259`), so it never clears until r1 is closed or the kernel restarts.

Sequence B: `results = [ezsdr.run(s, duration=1) for s in specs]` over the ssh wrapper leaves N ssh connections and N remote servers alive until
the list is dropped; nothing in the draft closes a dropped result (no finalizer is specified).

What I VERIFIED: in the clean case nothing in the server needs to keep the device after the Run. `assemble` gives the `Bundle` to the Assembly
(`catalogue.rs:205-207`), `Config` holds only the opener closures (`lib.rs:59-73`), and `RunHandle::finish(self)` consumes the handle
(`mod.rs:615-619`), so the device can be dropped before `ran` is written. That is still INFERRED for the UHD Module's own threads.

Fix (cheap, inside B):
1. Make "the device is released before `ran` is written when the Run ended cleanly" a rule with a test in S1: on the FakeDevice opener, the device's
   drop is observed before the reply (the opener's `Arc` strong count, or a drop flag). E11 becomes pinned and `close()` stops being load-bearing.
2. State the contract honestly in EA-16: an open result holds a server process; it holds the device only after a loss or a hung stop (UR-16, UR-29).
3. `RunResult` closes its connection when it is collected (`weakref.finalize`), and a `refused` whose text is a claim failure gets one Python-side
   line: "an earlier RunResult or Session of this process may still be open".
4. S4 adds the row: two `ezsdr.run` in a row with the first result left open → the second runs.

### M2. A refused `run` may be retried in the same process, which is the situation the draft defers C to avoid; and the device opens before the Spec is parsed

Principle 2: "A `refused` request may be retried"; S1 test (5): "retry allowed". But §3 rejects C for now because "a kept device (UR-29) stays in
UHD's per-process cache, so a re-open in the same process would hand the lost device back", and E9 (re-open in one process) is half INFERRED.
The server opens the device in `assemble` before the Kernel sees a document: for `connect` at `lib.rs:288` before `coordinator::connect`
(`:304`), and `start_spec` parses only after it has the Assembly (`mod.rs:462-466`). The draft's own table lists "a document that does not parse"
and "two failed reference locks" among the `refused` cases.

Sequence:
```
hello
run { spec: <typo: does not parse>, profile: X310 }   # device opened, sources and time set (UR-7), then SpecError → refused
run { spec: <fixed> }                                  # second open of the same args in one process
```
Wrong outcome: (a) a parse error costs a device open of seconds and one disturbance of daisy-chained followers (KL-51) for a Run that never
existed; (b) the second open is C's unverified territory — after a refusal on the loss path every opened device is marked and "stays held to the
process end" (UR-5h, `design/18-uhd-radio.md:209`), so the retry meets UR-5's serial registry or UHD's cached object (E2), not a fresh device.
Python never retries (it closes the server on `refused`), so the promise buys nothing.

Fix (deletion): a `run` that is refused exits the server (`.exiting()`, as `connect`'s `ended` does, `lib.rs:320`); principle 2 becomes "one
server, at most one `run` attempt". In `Server::run`, parse both documents (`ExperimentSpec::from_json`, `BindingProfile::from_json`) before
`assemble`, so a document error opens nothing; S1 test (4) gains "a Spec that does not parse → the opener is never called". The same retry hole
exists for `connect` today (`lib.rs:288-306`, no `.exiting()`): pre-existing, file it, do not fix it in this step.

## 3. Minor findings

- **m1 (D4). Ctrl-C is the only early stop, and it throws the Run's results away.** §2 says a Spec Run "ends only at its horizon, at its scheduled
  `Stop {}`, by its Policy, or when its client leaves". On hardware a Run is real time, so interrupting a long one is ordinary use. Then: no
  `RunResult`; the Manifest is "on the server's host only"; and Python never learned the directory (`session-<pid>-<n>` is first told in `ran`;
  a Session learns `dir` at `connected`, `main:session.py:725`). Over ssh the captures cannot be read through the protocol at all. The server side
  already does the right thing: the handler returns after the disconnect signal and `write_reply` sends `ran` (`transport.rs:143-144`), but
  `Connection._abandon` has closed the output (`_client.py:117-126`). Lean answer for now: say it in KL-43 (d) and EA-16 ("an interrupted
  `ezsdr.run` leaves its Manifest and captures under `runs_dir`; pass `runs_dir=` to know where; bound a Run with `duration`"). The real fix is
  alternative X2 (§4), not more machinery here.
- **m2. The interrupt path must wait for the server's exit before it re-raises**, as `connect` does (`main:session.py:1205-1209`,
  `Connection.close`, `_client.py:128-142`). The draft's table does not say it; S2's test only checks the Manifest on disk. Without the wait,
  `except KeyboardInterrupt: ezsdr.run(...)` races a 2 s claim wait (`x300_claim.cpp:60-76`) against the first server's cleanup.
- **m3. A scheduled `Stop {}` with no `duration` on a device-paced Run is an untested path.** The shared drive uses horizon tick `i64::MAX`
  (`lib.rs:414-420`) and discards the result (`let _ = child.run_until_end(horizon)`, `:423`). On a device-paced Run that is
  `advance_to(i64::MAX)` (`stepping.rs:603-605`), which schedules a wake at that tick on the Authority (`stepping.rs:526`; UHD's accepts it,
  `main:crates/ezsdr-radio-uhd/src/authority.rs:300-310`). `kg_05_…_ends_at_its_scheduled_stop` uses a 10 s horizon
  (`crates/ezsdr-kernel/tests/device_paced.rs:1236`), and children never ran device-paced. If the schedule or a tick conversion refuses, the
  drive returns at once and `finish` ends the Run `Stopped { client }` having run nothing, with no error (INFERRED). S1 test (2) must include
  this case on the FakeDevice, and the top-level drive must not discard a `NotOnPrimaryRoot`.
- **m4. `finish` after `ran` is not needed.** Closing the input already ends the server with status 0 (`transport.rs:87-90`, `main.rs:83`), and
  `Connection.close` already does that and waits. The draft adds a request state, a retained Manifest ("`finish` → the same Manifest", S1 test 1)
  and an EA-15 clause for a reply nobody reads. Delete: `close()` is `Connection.close()`; after `ran` only `read` is served.
- **m5. Keeping the handle in the `Server` so that `Drop` writes the Manifest is state for the panic path only.** The input's end is handled by the
  watch while the handler holds a local handle (F10). A panic unwinding through the handler still stops the radios (KC-46c, `mod.rs:635-643` (`Drop for RunHandle`)).
  A second owner of a `RunHandle` beside `live` is the "State" problem of AGENTS §9 *Maintainability*. Keep the handle local; EA-15's "every
  exit writes `manifest.json`" stays a Session promise, and the draft's EA-15 row drops its last clause.
- **m6. `Ran.entry` optional loosens the child's reply.** A child's `ran` always has an entry (`lib.rs:440`, `main:session.py:1020`). Give the
  top-level Run its own response (`spec_ran { manifest, path }`), or reuse `finished`'s shape; do not make a guaranteed field optional.
- **m7 (D8, E7). "A lost device stays claimed until its server exits" is unverified and probably wrong for a link loss.** UHD's task loop ends at
  the first exception (`host/lib/utils/tasks.cpp:48-62`: "The task loop will now exit"), and `claimer_loop` is `claim()` + sleep
  (`x300_claim.cpp:20-24`), so once a poke fails on the dead link the kept device stops renewing (INFERRED: that the poke throws; the firmware's
  expiry is unread, as the draft says). KL-49's sentence predates this draft; do not copy it into KL-24's rewrite as a cost of `ezsdr.run`
  without a bench row (pull the cable, restore it, run again with the first server alive).
- **m8 (D2). The #37 edit is not caused by B.** Top-level Spec Runs without an action log exist since Phase 1 (`start_spec_run`), and RS-1
  (`design/04-run-and-session.md:105`) is the normative text. `ezsdr.run` is the Experiment API's entry in the Python package, not an Easy API
  interaction (§54: "The Easy API does so through Sessions", `09-provenance-validation-and-ownership.md:156`). Editing a §65 invariant inside a
  feature step is scope; §54's one sentence is enough.

## 4. Alternatives

**X1 — B, leaner (recommended; replaces nothing the owner chose).** The same `ezsdr.run(...) -> RunResult`, with: (1) a refused `run` exits, and
documents are parsed before the open (M2); (2) the device release before the reply pinned by a test, a finalizer on the result, the honest
contract (M1); (3) no `finish` after `ran`, no handle in `Server`, an own response instead of an optional `entry` (m4–m6). Server state added:
one flag ("a Spec Run has been answered: only `read`"). Cost against the draft: less code and three fewer promises (retry, `finish`→same
Manifest, Drop-writes). Makes impossible: a non-Python client retrying `run` on one process — C would reintroduce that deliberately, with its
loss rule.

**X2 — beside B, later (record it next to A and C): a server that serves a finished Run.** `hello → open_run { manifest: <path under
--runs-dir> }`, then `read` of that Manifest's artifacts. Python: `ezsdr.open_run(path, server=…)`. It would give an interrupted `ezsdr.run`
(m1) and an interrupted Session (KL-43 d) their Manifest and captures over ssh, and let `RunResult` stop owning a process at all. Cost: one
request, EA-13 widened from "this server's Runs" to "a Manifest under this server's `runs_dir`", a second ssh connection per later read.
Makes impossible: nothing. Not for this step: the need (m1) is real but not yet reported by a user.

**Considered and rejected.**
- *Spec Run as the server's live Run* (`run` stores the handle in `Live` and returns like `connect`; the client drives with `advance`, reads
  `events`, ends with `finish`). It reuses `finish`, `disconnect`, `Drop` and `scan` unchanged and gives progress and the directory at start. But
  the Manifest's artifact list exists only after `finish`, which exits (`lib.rs:450`), so reading still needs an "ended, serving reads" state, and
  the device would be held while the client reads. More protocol surface for the same new state.
- *A non-owning result that reads every capture before returning.* A hardware Run's captures can be gigabytes; a size threshold would be a rule
  users must learn. No.
- *A result that reads the file itself.* Breaks ssh (principle 7).
- (B2) the CLI mode and (B3) `run_child` before `connect`: the draft's reasons hold.

## 5. D2–D8

| | Verdict | Reason |
|---|---|---|
| **D2** Vision wording | **Change**: add §54's sentence, calling `ezsdr.run` the Experiment API's entry from Python; leave #37 alone, or align it with RS-1 in a separate docs commit | m8 |
| **D3** Python form | **Agree with the signature; change the ownership text** | M1: release before the reply pinned; `close()` closes the input (no `finish`); a finalizer; `with` in every example. `read` and `pieces` on the result are needed (no Session to ask; `CaptureGap` points to `pieces`) |
| **D4** Errors | **Agree, with three additions** | A refused `run` ends its server (M2); every exception path waits for the exit before raising (m2); the interrupt row says the results are reachable only on the server's host and how to find them (m1). "Never raised for a Run that ended badly" matches `Session.run` and is right |
| **D5** Captures as files | **Agree** | Parity with a child (EA-7e). Names cannot collide (F6). Memory later is additive |
| **D6** `session-<pid>-<n>` | **Agree** | A second naming rule buys nothing; `run.kind` tells. The directory is unknown to the client until `ran` (m1): `runs_dir=` is the answer, not a new name |
| **D7** `sweep.py` uses `ezsdr.run` | **Agree, if S4 runs `sweep.py` itself on the X310** | The claim "so it runs on an X310" is otherwise unmeasured: S4 as drafted runs one receive-only Spec, not the example (three opens, each with KL-1's about 4 % lock failure). EA-19 must stop calling it "§54's loop" unless D2's sentence lands. Afterwards the child form has a test but no example (note n1) |
| **D8** KNOWN_LIMITATIONS | **Agree, minus one claim, plus one** | Do not state that a lost device blocks the next `ezsdr.run` until the earlier server exits (m7). Add the interrupt case to KL-43 (m1). KL-24's old workaround ("one Session per step", `main:KNOWN_LIMITATIONS.md:327`) stays valid beside `ezsdr.run` and costs the same open |

## 6. Check of the draft's evidence

| Draft claim | My check |
|---|---|
| §1 `start_spec_run` exists, Lease attached | VERIFIED `crates/ezsdr-kernel/src/coordinator/mod.rs:457-459` |
| §1 every request but `hello`/`connect` needs the Session; a device-paced child gets `empty_assembly` and KC-37a's refusal | VERIFIED `lib.rs:216-219`, `:388-393`; `pipeline.rs:1166` |
| §1 Python spawns one server per Session; `RunResult` reads through its Session | VERIFIED `main:_client.py:65-76`; `main:session.py:692-712` |
| §2 "`close()` never raises" with `finish` sent first | Holds only if `finish`'s `ProtocolError` is swallowed; moot under m4 |
| §2 Ctrl-C ends the Run orderly and the Manifest is written | VERIFIED by reading: `transport.rs:27-33, 49`, `watch.rs` `fire`/`add`, `mod.rs:591-604`. No test exists yet for a Spec Run |
| §4 principle 2 "a `refused` request may be retried" | Contradicts §3's reason against C (M2) |
| §5 KL-2/KL-49 row "a lost device stays claimed until its server exits" | Not verified; contradicted for a link loss by `tasks.cpp:48-62` (m7, INFERRED) |
| E1 claim across processes | VERIFIED `x300_claim.cpp:20-24, 53-76`, `x300_impl.cpp:255-259, 413-414` (v4.10.0.0) |
| E4, E5, E6, E9, E10 | Not re-checked beyond `main:handoff.md:43` (E10, VERIFIED) |
| E11 device released at a clean end | Server side VERIFIED as possible (M1); Module threads INFERRED. The draft's "the exit settles it" is what M1 objects to |
| §8 "risky" | Agree: a lifecycle and a fake-against-hardware boundary |
| §0 "No Kernel, Vocabulary or Module change" | Agree; nothing I read needs one |

## 7. Notes

- **n1.** After D7 Python has two ways to run a Spec: `sdr.run` (Simulation only) and `ezsdr.run` (everywhere). The brief keeps children; record
  for the freeze review whether `Session.run` still earns its place, since its remaining unique value is the parent record and RS-25a's checks.
- **n2.** A Run that reaches its `duration` ends `Stopped { client }`, not `Completed` (`ending.rs:202-206`); only a scheduled `Stop {}` gives
  `Completed` (`device_paced.rs:1237`). Same as a child today, but hardware users will test `termination` for success: say it in EA-16.
- **n3.** Remote use: `close()`'s kill after 30 s kills ssh, and the remote server may hold the claim until its 60 s fail-stop; a long silent Run
  can lose an idle ssh. One line in the remote-use text (`ServerAliveInterval` in the wrapper) is enough.
- **n4.** With a fixed Sink `dir` (the lab's `EZSDR_PROFILE`), every run of a sweep leaves its capture file; nothing deletes them. Same as
  `keep=True` today; worth a line in KL-24's rewrite.
- **n5.** S4 should record the wall time of open, run and close separately, so that C's need is decided from a number.

## 8. Not checked

No build and no test was run. Not read: the UHD Module's stop and thread ownership (E11's Module half), the X300 firmware's claim expiry,
`ceil_convert` and the device-paced wait for tick `i64::MAX` (m3 is a required test, not a shown defect), specs 03/05/18 beyond the cited lines,
and the brief beyond its constraint lines.
