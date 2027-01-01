# Issue #168: stop one booked receive start, and withdraw one capture request (step-0 design)

**Basis.** Every `path:line` is on `main` = `aef9ca75`. Short names: `design/07` = `design/07-radio-model.md` and so on; `timeline.rs` and `radio/lib.rs` are in `crates/ezsdr-radio/src/`; `mock/` = `crates/ezsdr-mock-radio/src/`; `uhd/` = `crates/ezsdr-radio-uhd/src/provider/`; `session.py` = `python/ezsdr/session.py`.
**[P]** = seen on a throwaway prototype of exactly this design, on the simulated radio or on the UHD crate's fake device; its diffs are beside this file: `proto-181.diff`, sub-step 0 alone, against `main`, and `proto-168.diff`, the rest, on top of it. Nothing ran on hardware. **VERIFIED / INFERRED** mark hardware claims. The work itself is in `brief.md`, the tests in `test-plan.md`.
`a`, `b`, `c` are three booked starts in that order, `b` is the one to stop, and `ra`, `rb`, `rc` are their capture requests. Instants are ms of the Run, at 1 MS/s unless said otherwise.

## 0. In short

1. `sdr.rx.stop(b)`, with what `b = sdr.rx.start(...)` returned, ends that start and no other. `sdr.rx.cancel(r)` withdraws that request and no other. `sdr.rx.stop()` stays exactly as it is.
2. `stop(b)` sends one new radio verb, `radio.stop_rx`, which names the start's Action id and may ask where that start stood. `cancel` sends the `sink.cancel` that a timeout already sends. No Kernel type and no schema changes.
3. Both Providers share the receive line. There, a start that has not taken effect becomes a start of no sample at its own instant, and that instant stays, whatever is stopped before it later. So no new start begins before it (**KL-75**); one without `at` that has to wait for it warns.
4. **#181 comes first** (sub-step 0): on a receive Replay radio a start behind a record that never began is booked too early at low rates. `stop(b)` would meet that defect more often. One constant in each Provider repairs it (4.1). It lands by itself.
5. **One hardware premise is not measured** (4.6): a start sent to the device while a cancelled one's instant is still ahead begins where it should. The owner decided (2027-01-01): build without a fallback, measure it on the first bench day, and do not release v4.0 before it has passed.
6. Counted on the prototype: +261 −44 lines of production code (Rust +169 −21, Python +92 −23), +1 418 −66 of tests; #181 is +10 −5 and +140 −36 of them. Two new rules (**RM-46**, **EA-17k**) and one new limitation (**KL-75**).

## 1. What the user gets

### 1.1 The help text of `stop`, second part (the first part, plain `stop()`, gains "those queued without `at` sooner")

```text
``stop(b)``, with what one ``start()`` returned (or the ``entry`` of the ``Rejected`` it raised), ends that start alone (RM-46): not begun, it receives nothing; running, it
ends here; with ``samples`` or without. The others keep their instants, so a queue made without ``at`` has a hole where ``b`` was::

    b = sdr.rx.start(t, samples=n, gain={0: 30}, wait=False)
    rb = sdr.rx.request(n, at=t)
    c = sdr.rx.start(u, samples=n, wait=False)
    rc = sdr.rx.request(n, at=u)
    sdr.rx.stop(b)
    sdr.rx.cancel(rb)      # after the stop, before c begins

``rb`` left there would record ``c``: made with ``at`` it then raises ``CaptureGap``, made without it says nothing. Without ``at``, ``rc`` can also begin with the last samples
of a ``b`` that was running. The gain stays 30, for ``c`` and for later starts, until ``gain`` is given again. No new ``start()`` begins before the instant ``b`` had, and one
without ``at`` warns when it has to wait for it (KL-75).
``Rejected`` when ``b`` reached its scheduled end: its samples were received. Otherwise nothing is said, also when ``b`` was stopped before, and the return does not tell
whether ``b`` had begun.
```

`cancel`: "Withdraws `handle`'s request at once, and no other: the next one takes the samples that follow (EA-17k). Returns what it had recorded, an artifact that `sdr.pieces` reads, or `None` when that is nothing: a request that had filled is returned whole. One cancelled before, or timed out, is left as it is."

### 1.2 `stop(b)`, case by case [P]

| `b` | What happens | What the user sees |
|---|---|---|
| booked, not begun | nothing of it is received: no SampleClock, no `segments` row | the `stop_rx` entry at once; no message, also later |
| running | cut when the radio takes the call, as by `stop()` (RM-16) | the same |
| near its beginning: 76 calls from 12 ms before its first sample to 3 ms after it | up to the first sample's instant: nothing of it. After it: what was received until the call. `c` at its instant in all 76 | the same; the return does not tell which it was |
| reached its scheduled end, also while a receive Replay radio still reads it out | nothing; the readout is delivered whole | `Rejected`, T1, each time |
| stopped before, or cut by a plain `stop()` | nothing | the entry, no message |
| refused by the radio (`e.entry` of the `Rejected`) | nothing | the entry, no message |
| of another Session; of another receive stream or radio; refused before it reached a radio | nothing is sent | `Error`, T2; T3; T4 |
| a copy (`b.copy()`, `dict(b)`, read back from JSON), a transmit entry, a number, an instant | nothing is sent | `Error`, T5 |
| inside `aligned` | nothing is sent | `Error`, T6 |
| any, and the radio's answer is missing: a defect of its Provider, never seen | the stop was sent | `Error`, T8, at once: the call waits for nothing |

- **T1** `radio.COMMAND_REJECTED: MR-29: nothing of this start is left to stop: its segment reached its scheduled end (RM-46)` (`UR-26:` on a USRP). It says what the radio knows, not that anyone recorded the samples.
- **T2** `this start() was made in another Session: stop it there (RM-46)`; **T3** `this start() is of another receive stream: sdr.rx_streams[1].stop(...) ends it (RM-46)`; **T4** `this start() was refused and booked nothing: there is nothing to stop (RM-46)`
- **T5** `stop() takes nothing, or the entry a start() of this stream returned (that object, not a copy), not dict (RM-46)`
- **T6** `EA-16: stop acts at the call, not at the block's instant, so it is refused inside aligned; call it before or after the block` (today's text; `cancel` has the same)
- **T8** `the stop was sent, but the radio answered nothing, not planned once: it is not known whether it ended this start (RM-46)`

The issue's own example, three `start(samples=10_000)` in the default, waiting form, raises T1: the third call returns at 61.0 and `b` ended at 51.0. The help text therefore uses `wait=False`.

### 1.3 A start without `samples` (it runs until a stop) [P]

| `b = sdr.rx.start(t, wait=False)` | After `stop(b)` |
|---|---|
| booked for 101, stopped at 1 | it never begins, and nothing is said (watched for 200 ms). Before the stop a further `start()` is `Rejected`; after it, it is taken as in 1.4 |
| running since 16.0, stopped at 48.0 | received from 16.0 to 48.0. The next `start()` is taken; a second `stop(b)` is silent |
| refused by the device at its instant | `stop(b)` changes nothing: the stream stays on until a plain `stop()`, as today (`design/07:326`) |

The refusal that a further `start()` or a value gets before that (`session.py:1276`, `:2583`) gains a clause: `… or has a start without samples booked (stop(b) ends that, with the b its start() returned), and takes no new start: once it runs, sdr.rx.stop(), then sdr.rx.start(...)`.

### 1.4 A new start after `stop(b)`: `b` booked for 151, stopped at 1 [P]

| New start | Begins | Call returns | Message |
|---|---|---|---|
| `start(t)`, `t` = 151 (`b`'s instant), 101 or 152 | 166.0 | 161.0 | the one it has today: `EzsdrWarning: rx stream 0 of radio was asked to start at 0.151000 s and was moved to 0.166000 s: ask further ahead`; its `capture(n, at=t)` raises `CaptureGap: EA-17: capture_5 starts 15.000 ms after the asked instant: …` |
| `start()` | 166.0 | 161.0 | **T7**, once the start is booked and before the call waits |
| `start(t)`, `t` = 171 | 171.0 | 166.0 | none |

**T7** `EzsdrWarning: this sdr.rx.start() begins only after 0.151000 s: a start that sdr.rx.stop(...) ended was to begin then, and no new one begins before it (KL-75)`

- A start at or before the cancelled instant is neither refused nor dropped. It begins behind it by the wait there is behind any segment (RM-25), 13 ms and one packet: 13.0 ms at 200 MS/s, 15.0 at 1 MS/s, 33.7 at 98 kS/s, the same on a host radio and, after #181, on a receive Replay radio.
- T7 is said only when that instant is what the start waits for: not when it has passed, when a start booked behind `b` is still to run, for another stream, or for a start with an instant (its own or `aligned`'s), which keeps its one message. A start the radio refuses is not told to wait either. Made an error, T7 is raised by that `start()` with the start booked and its values set (the message of a timed one comes from the next call, and its start stands too). A start made with `Session.submit` behind `b` is not counted: the next `start()` is told `b`'s instant, behind which it does begin.
- T7 names the instant the radio answered `stop_rx` with (section 3). Only the radio knows it for a `b` without `samples`. `a = start(samples=10_000_000)`, `b = start()`, then `stop(b)`, `stop(a)` at 0.1 s: the next `start()` begins at 10.046 s, behind the 10.031 s at which `b` stood, and says so; from what the client knows alone it waited those 10 s in silence.
- Right behind that instant a new start can still come later than it would without `b`, by what is left of the wait (at most 5 ms at 1 MS/s, 24 ms at 98 kS/s). Nothing is said then.

### 1.5 `cancel(r)`, case by case [P]

| `r` | Returns | Afterwards |
|---|---|---|
| not begun | `None`, no Run time passes | the next request is whole |
| partly filled (100 000 asked, 30 ms in) | its `partial` artifact, 29 000 samples | the next request goes on from there |
| already filled | its whole artifact | `result(r)` still works; samples in memory are read once (KL-52) |
| cancelled before, or timed out | `None`, nothing is sent | `result(r)`: `Error` `EA-17: this request was cancelled, so its handle is no longer usable; make a new request, or …` (`timed out after 0.01 s and was cancelled` as today) |
| refused by the recorder | raises `Rejected`, as `result` does | |
| of another Session; of another output: also when cancelled before | `Error` `EA-17: this request belongs to another Session; use it there`; `EA-17: this request is of output rec1, not rec; use it on that output` | the request goes on |
| what `start()` returned; anything else | `Error` `EA-17: this takes what request() returned, not the entry of a start, which stop(b) ends`; `…, not dict`. `result` and `pieces` say the same (today an `AttributeError`) | |

### 1.6 `stop(b)` and the three requests [P: simulated host radio at 1 and 25 MS/s, Replay at 200 MS/s]

| Requests made | `b` had not begun | `b` was running |
|---|---|---|
| with `at` | `rc` whole, whatever the order of `stop` and `cancel` | the same |
| without `at` | the same | host: whole after `stop`, `cancel`; `CaptureGap … spans 2 SampleClocks` after `cancel`, `stop`. Replay: that `CaptureGap` in either order |
| `rb` not cancelled | with `at`, `rb` raises `CaptureGap … starts 100.000 ms after the asked instant`; without, it returns **`c`'s** samples and says nothing. `rc` raises `CaptureTimeout` | `rb` holds the rest of `b` and then `c`'s first samples: `CaptureGap … spans 2 SampleClocks`. `rc` raises `CaptureTimeout` |

So "cancel it before the next segment begins" is needed but not enough once `b` runs: what `b` had received is still on its way, on a Replay radio as its readout, on a USRP as its last block (INFERRED). The help text says "after the stop, before `c` begins" and makes the requests with `at`.

### 1.7 UX check

1. *Is each message enough to act on?* T2 to T6 and the `cancel` texts name the call to make; T7 names the instant and the cause; T1 says nothing remains to be done; T8 only reports a defect, and says what is not known. 2. *How few lines?* One each. 3. *Is the KL entry a real limit?* Yes, and it can go (section 7, 4).
4. *Blind prediction*, programs to hand out and what [P] did: **P1** the help text's example: `rc` is whole (151 to 161), nothing of `b`. **P2** the same with `b` 4 ms in: `cancel` returns 4 000 samples, `rc` whole. **P3** `b = start(after(1.0), wait=False)`, `stop(b)`, `start()`: T7, and the call returns at 1 018.0. **P4** the example without `at` and without `cancel`: `rb` holds `c`. **P5** the issue's three waiting calls, then `stop(b)`: T1.

## 2. What happens to everything else

| Thing | After `stop(b)` | Why, and today's line |
|---|---|---|
| Later segments | Each keeps its origin to the tick, also when a plain `stop()` cuts `a` afterwards. Queue without `at` at 16, 41, 66: 16 and 66 after `stop(b)`; with `b` stopped 4 ms in: 16, 41 to 45, 66. A plain `stop()` at that moment moves `c` to 60 [P] | decision 1; the radio has answered `c` `planned` with that instant (`design/07:491`) |
| The hole | cannot be closed in this version: after `stop(b)` and `stop(c)` a new start begins at 81, not at 41 [P] | KL-75 |
| SampleClocks | none for a `b` that had not begun; a cut `b`'s ends at the cut; `c`'s is untouched | made when a segment begins, registered with its first block (`design/07:325`) |
| Values sent with `b` | stay set: `gain` 30 for `c`, which was booked after them, and for later starts [P] | decision 2. EA-16b keeps the values of a start that was booked and did not start (`design/16:209`), and setting them back would be defined only if `b` was the last to set the key |
| Capture requests | untouched (1.6) | decision 3 |
| `b`'s own answer (`report_start`) | with `samples`: `planned` was answered at the booking, nothing more. Without: `not_started`, which Python does not tell [P]. No `LATE_COMMAND` for `b` | `design/07:491`, `:493`, `:321` |
| `_owed` (default timeout on Replay) | not shortened, as for `stop()`: a capture that can never fill waits longer, no other does | `design/16:279`, `session.py:2164` |
| Manifest | the action log has `start_rx` and `stop_rx` with the id it names [P]; no `segments` row for a `b` that never began, a row that ends at the cut for one that ran | RM-43 (`design/07:480`) |

## 3. The mechanism

`radio.stop_rx` is a `CompileRule::Command {}` like `start_rx` (`radio/lib.rs:320`). Its target is the receive stream's node and its only param `radio.rx.start_action`, an Int of at least 0: `b["outcome"]["dispatched"][0]`. It acts when it is received; an `at` of its own and any other param are refused. Like a start it may ask with `radio.report_start` (RM-44): it is then answered `planned`, with the instant at which the start it names begins, began or was to begin, and with none when nothing of that start was left. The event and its payload are the ones there are today. The answer is there when the `submit` returns, on both Providers (KC-21a, `design/06-kernel-coordinator.md:280`; [P], with the UHD Module's own threads), so Python reads it and waits for nothing. `sink.cancel` names a request the same way (`design/10-host-data-path.md:67`). A component can send it too, with the id its `submit` returned. An id of no start of the stream changes nothing and is not refused: once a line is pruned the radio cannot tell an id it has forgotten from one it never had, so the Easy API checks before it sends. **Kernel types and schemas: unchanged**; the freeze tests pass.

| Rejected | Why |
|---|---|
| A param on `Stop` | `Stop { target }` has no open map: a Kernel major for a radio feature |
| Hold starts back in the client | `start()` dispatches at once, and that is what makes queued segments punctual; raw clients and components would gain nothing |
| A `Stop` target that names a segment | a target resolves to a resource node (KC-23) |
| Plain `stop()` cancels bookings | a Spec hands its starts over at the Run's start, so a scheduled `Stop` would delete the later ones (KL-66; the owner's decision of 2026-12-25 stands) |
| A general "cancel Action" in the Kernel | a framework for one use |
| T7 from what the client knows (this design until its last check) | a start without `samples` is never told where it stands, so the warning was missing exactly where the wait is long (1.4), and it named the instant of a start the radio had refused |
| Free `b`'s instant for a new start (the first draft) | needs two repairs in uhd-rx, and takes away the room a fallback for 4.6 has; waits for the bench row |
| Take a plain dict or a copy of `b` | two Sessions that run one script give the same Action ids [P], so a `b` without its Session could stop another's start |

## 4. What changes in the code

### 4.1 First #181: the wait behind a record that never began (both Providers)

After every end of a record the Replay owner sweeps the port for `w_r`, one 2 032-sample packet and 3 ms (`design/07:456`, `design/18:426`), also when the record was cancelled in its lead. The plan counted that only behind a readout (`rx_ready`, `design/07:459`): the line's own wait behind a cut was set to 0 (`uhd/control.rs:355`, `mock/lib.rs:2736`). Where `w_r` is longer than the 10 ms lead the next record is commanded too late. **Repair:** the line of a receive Replay stream gets `call` = that packet and keeps the allowance, which is `w_r` exactly.
On the UHD fake, 2 000 samples asked, 80 cases: 18 short before (1 of 8 at 250 and at 200 kS/s, 8 of 8 at 98 kS/s behind a stop in the lead, **and 8 of 8 at 98 kS/s behind a start the device refused**, which the issue does not say), 0 after. MockRadio needs it too: it recorded all samples where the UHD fake recorded none, so it accepted what a USRP would not. A record behind one that ran does not move, however short that was: its readout is longer. **A record behind one that never began now begins `w_r` later at every rate**, 5.032 ms at 1 MS/s and 3.01 ms at 200 MS/s, also where today's wait was enough: all 80 origins move, to the instant calculated in the test.

### 4.2 Shared: `Line::stop_start(seq, stop) -> Result<bool, TimeError>` beside `book` and `refuse` (`timeline.rs:217`, `:231`), 25 lines

1. `b` is not in the plan: `true`, nothing changes (the Provider knows whether it reached its end). Its bound has passed: `false`. It has no bound and is cut already: `true`, nothing changes, or a second stop would cut the segment behind it.
2. Pin `b` **and** the segment behind it: raise each item's `ready` to its origin minus the lead, so that planning again gives the same origin, now and after a later `Stop`.
3. `b` has not taken effect (`e` after the receipt): its item becomes `Start { bound: Some(0) }` with `refused: true`, an empty segment that is never planned. `bound_end` and `State::begin` (`:295`, `:609`) then place later starts behind it, and the stream is no longer streaming. It has taken effect, or is in its start lead: push the same `Stop` item a plain `Stop` books.
4. Plan again; on an error nothing has changed. Only the line itself can be brought to one (a stop near the end of the time range, more than one sample a root tick); no radio of either Provider has such a clock.

`radio/lib.rs` gets the names, the param's parser, T1 and one `VerbDecl`. `AskedStarts` and `Bookings` do not change: the existing sweep answers `not_started` for `b`, and a `stop_rx` that asks is answered like a start that is only planned.

### 4.3 Simulated radio (one thread, no lock)

A new arm in `handle_action` (`mock/lib.rs:2743`) beside `start_rx` (`:2799`) and its `fn stop_rx`: parse, `rx_replay_release(now)` as the `Stop` arm does, find the start, read its origin for the answer, `stop_start`, or say why not; an error of the line is a refusal, not the end of the Run. `take_question` (`:1009`) takes its question too, and a lost radio or a failed stage (`refuse_actions`, `:1669`) refuses it by name, as a start. `RxStream` (`:426`) gains `actions` (arrival number to Action id, for every booked start, linked or not, pruned with `snapshots`) and `ran_out`, the ids of the starts whose segment left the line at its own bound, filled in `prune_rx` (`:3643`). Without `ran_out`, T1 would turn into silence once the line is pruned. It keeps one id a start for the whole Run: a `shortcut:` comment says when to bound it.

### 4.4 UHD Provider

- **uhd-control**, `carry_out` (`uhd/control.rs:463`): a new arm beside `start_rx` (`:582`), in **one section of the `streams` lock**: refuse after a loss by name; `replay::rx::release` (`uhd/replay/rx.rs:67`); `Streams::stop_start`, new in `uhd/core.rs`, which finds the start by `ColdConfig::action` (`uhd/control.rs:71`) in `configs` (`uhd/core.rs:426`) and reads its origin; `release_streams`; then the answer. `book` (`uhd/control.rs:437`) takes its question too. `StreamState` gains `ran_out`, filled in `prune` (`:771`).
- **The Replay owner's `begin()`** (`uhd/replay/rx.rs:358-391`): it read the record's length from the line's item after the configure, without looking whether the plan still holds the record. Stopped in between, the item says 0 samples, and the device refused the record with `UR-2c` under `b`'s name [P: 2 of 12 stops inside that turn; 0 after]. The check it already makes before the first command moves into the section that reads the length: idle when the record is gone.
- **uhd-rx: no line changes.** It reads the plan at every turn, and a segment gone from it reads as cut at 0, as after a plain `Stop` in the start lead. It knows its segment by origin and configuration only (`uhd/rx.rs:1087`), so it would take a new start at `b`'s own instant for `b`. Step 2 of 4.2 is what rules that out: without the pin of `b` itself, a bounded start the device refused in front of `b`, then `stop(b)`, a plain `stop()` and a new start gave exactly that (Astra, Neon), with `b`'s gain and `started` for `b` [P].
- **Evidence [P].** "Stop `b`, start `d`" before every single taking of the `streams` lock by uhd-rx, with and without an LO wait, `d` at `b`'s instant, 20 ms before it and untimed, alone, behind a running segment and behind one the device refused, which a plain `Stop` then cuts: 1 626 interleavings, 324 wrong without the pin, **0 with it**. Replay owner: 192 records stopped and replaced at four rates from 1 MS/s down to 98 kS/s, and 80 runs with another record before or behind: every other record whole, at its own origin.

### 4.5 Python, and the races

`Rx.start` returns a private `dict` subclass that knows its Run, and a `Rejected` carries the same; `_Stream.stop(start=None)` (`session.py:1189`; `Tx` has its own) checks T6, T5, T2, T3 and T4, in that order and before it sends anything, submits, asks, reads its one answer out of the events that came with the `submit` (none or two: T8), and keeps the instant it is answered with; `Rx._tell_held` warns with T7 from that, once the next start is booked. `Output.cancel` checks type, Session and output, then whether the request is already ended, then calls `_cancel` (`session.py:2238`), which a timeout uses; the handle's `_timed_out` becomes `_ended`, the words of its error.

| Race | What decides | Outcome |
|---|---|---|
| with `b`'s beginning | the one `streams` section (UHD), the one thread (Mock) | taken back or cut; `c` the same |
| while `b` is configured or waits for its LO | the configuration is abandoned, as for a plain `Stop` (UR-42, `design/18:322`) | nothing of `b` is started |
| `b` armed on the device | the plan no longer holds it: uhd-rx sends the untimed stop at its next turn | no sample of `b` |
| with `b`'s end | the bound's instant against the receipt | cut, or T1 |
| with a loss | order in the section | after it: refused `UR-29: the device is lost` (`design/18:570`). A `b` stopped just before it may be answered `uncertain`, as after a plain `Stop` |
| with the Run's end | the order of the calls | what `b` had received until the stop; nothing of a `b` not begun |
| other streams' readouts behind `b`'s on one link | `release` before the change (RM-40, `design/07:460`) | none moves into the past |

### 4.6 Hardware claims

| Claim | Status |
|---|---|
| An untimed stop before the origin cancels a queued start: nothing of it arrives | VERIFIED: X310, one channel, 1, 10 and 100 MS/s, 30 of 30 on each of the two boards (`bench/2026-11-13-n67-records/README.md:8`) |
| A start sent right after that stop, while the cancelled instant is still ahead, begins exactly at its own, later instant. **This version needs it** when nothing runs before `b`: uhd-rx hands a start over as soon as it holds no other, so on the fake the calls are `rx_start b`, `rx_stop now`, `rx_start c`, all 100 ms before `b` [P]. Today's plain `stop()` relies on it only between a start's call and its first sample, 10 to 15 ms at 1 MS/s | **INFERRED, not measured.** The bench sent its fresh start only 500 ms after the cancelled instant (`crates/ezsdr-radio-uhd/tests/common/iii.rs:1272`). The FPGA source is clear: a stop empties the command queue, and the core then compares the time with the next command's only (`radio_rx_core.v:181-183`, `:479`, `:524-527`, UHD v4.10.0.0, read for this draft) |
| A start **at or before** the cancelled instant begins exactly | INFERRED from the same lines; **not used**, KL-75 |
| All of it with several channels in one streamer, and on N3xx / X4xx | INFERRED; the same core |
| On a receive Replay radio a stop before the origin cancels the record command, and `w_r` later nothing of it is on its way | INFERRED; the fake does it, and today's plain `Stop` in the lead relies on it. `hw_8c_rx_replay_module` stops only records that run |

**If the second row fails on the bench,** `c` comes late or not at all. **No fallback is built now** (owner, 2027-01-01). Bench row 14(i), receive only, runs on the first bench day; a failure is repaired before the release, and `handoff.md` says that v4.0 is not released before the row has passed. What a repair may and may not do: it holds back only the stream command of the next start until the cancelled instant has passed, after that start's configure and its LO wait (up to 100 ms, UR-42), which must not wait with it. The gap behind `b` is its room: 13 ms and a packet, of which the 1 ms poll and the stop's own lag (up to 2.89 ms, 3.00 ms on a loaded host, VERIFIED, same file `:19`) take a part, and the next start still needs its command lead. On a receive Replay radio the record must be armed in that room too.

## 5. Texts to change

**New, proposed wording**

- **RM-46** `stop_rx` (RM-12) ends the segment of one `start_rx` and no other. Its target is that start's receive stream node, its one param `radio.rx.start_action`, an Int of at least 0, the start's Action id; it carries no `at` and takes effect at its receipt. A start that has not taken effect begins nothing and counts for planning as a start of no sample at its instant (RM-25), so a start booked later begins behind that instant; one that has is cut as by a `Stop` (RM-16). Every other segment keeps its origin and its values, and the staged values stay (RM-21). The instant of the start it ends and the origin of the segment behind it are then moved by no later `Stop`. It is refused when that segment reached its own bound, unless nothing reads the stream. It may ask as a start does (RM-44): it is answered `planned`, `at` the instant at which the segment of that start begins, began or was to begin, and without `at` when the Provider holds no such segment or nothing reads the stream; a refused one `refused`. An id of a start stopped, cut or refused before, or of no start of the stream, changes nothing and is not refused: a Provider need not tell a start it has forgotten from one it never had, so a client checks the id before it sends it.
- **EA-17k** **Withdrawing a request.** `cancel(request)` of `Rx` and `Output` sends one `sink.cancel` (HD-11) and returns what the request had recorded: its artifact, partial, or whole when it had filled, or `None`; a request the recorder refused raises `Rejected`. A request it withdrew is dead as after a timeout (EA-17f); one that had filled is not. One withdrawn or timed out before returns `None` with nothing sent. What is no request, or one of another Session or output, is an `Error` with nothing sent, looked at first; so is the call inside `aligned` (EA-16).
- **KL-75** *No new receive start begins before the instant of one that was stopped.* **Symptom:** after `sdr.rx.stop(b)` of a start that had not begun, the next `start()` begins behind the instant `b` would have begun at, by 13 ms and one packet (15 ms at 1 MS/s, 34 ms at 98 kS/s), however early it was asked. One with `at` is moved and told; one without `at` waits, for as long as that is, and warns. The wait can be long: a `b` booked behind a long segment stands at that segment's scheduled end, even when that segment is stopped as well. A plain `stop()` does not lift it. **When:** every radio. **Workaround:** none in the Session; book a far start late, with `sdr.wait_until`, when something nearer may still be wanted. **Evidence:** RM-46; not measured on a USRP. **Status:** Ceiling (owner, 2027-01-01), until the bench shows a start at or before a cancelled instant.

| Text (line on `main`) | Change |
|---|---|
| with #181: RM-25 `design/07:320` | on a receive Replay radio the receive call of the wait behind a cut is one Replay packet, so that wait is `w_r` (RM-40), also behind a record that never began; the ready instant is also at least `last_end + w_r`. Its `## Changes` row names the delay: a record behind one that never began is booked `w_r` later, 5.032 ms at 1 MS/s, 3.01 ms at 200 MS/s |
| with #181: MR-46 `design/09:293`, its test list `:296`; UR-25 `design/18:538` | "with no host receive call and no allowance after a cut" → "with `w_r` after a cut, one Replay packet and the allowance, not the host's call"; the renamed test; the formula in brackets → "RM-25's" |
| RM-12 `design/07:161`, `:163` | the verb in the list, `→ Command {}` (RM-46) |
| RM-16 `:211`; RM-21 `:299` | a `stop_rx` too ends a segment; a booked start is cancelled only by a `stop_rx` that names it |
| RM-25 `:323` | a `Stop` may move the next origin, a `stop_rx` does not (RM-46) |
| RM-40 `:460` | a `Stop` "or a `stop_rx`" takes a booking off the readout queue |
| RM-44 `:485`, its table `:491` | a new sentence: "A `stop_rx` (RM-46) may ask in the same way. It has exactly one answer, under its own Action id and at its receipt, `planned` or `refused`; the start it names keeps its own answer." In the table's row `planned`, "or a `stop_rx`, also for a start that runs", `at`: "for a `stop_rx` the instant at which that start's segment begins, began or was to begin; none when nothing of it was left". `not_started` already covers a `b` that had not begun (`:493`) |
| MR-29 `design/09:214`, `:219`, `:408`; MR-44 `:275` | the Mock serves it, and its refusals; the test that says "the one command" is renamed; one that reaches a failed stage is refused by name and answered, as a start |
| UR-25, UR-26, UR-42, UR-17 `design/18:536`, `:567`, `:322`, `:425`; `:383` | uhd-control books it; served, refused, lost; it too ends the LO wait; its answer beside those of the starts; a Replay record stopped before its first command is dropped without a refusal. UR-26 says: "that a start handed to the device while a cancelled one's instant is still ahead begins at its own is INFERRED, not measured (bench row 14)" |
| EA-16 rows `design/16:148`, `:150`, `:151`, `:153` | `cancel` and `stop(start)` refused inside `aligned`; `stop(start)`, and that it reads its answer without a wait; what `start` returns, and T7: when it is told, and that a start made with `Session.submit` is not counted; `cancel` beside `request` |
| EA-16b `:209`; EA-16d `:212`; EA-17f `:275`; EA-17g `:277`; EA-17h `:279`; EA-18 `:281` | values stay when stopped by name; `rx.stop(b)` and `cancel` among the calls that tell no event; a cancelled handle is dead; `Output.cancel`; `owed` is not shortened; the names `radio.stop_rx`, `radio.rx.start_action` |
| KL-66 `KNOWN_LIMITATIONS.md:550-555` and the index `:25` | Workaround: `sdr.rx.stop(b)` for each start not wanted (RM-46, KL-75). Status: Ceiling for plain `stop()`, without "planned for after v4.0". KL-75 joins the index |
| README `:36`, `:38` | rows `sdr.rx.stop(b)` "at once. Only the start that returned `b` ends, or never begins" and `sdr.rx.cancel(r)` "at once. That request is withdrawn; returns what it had recorded, or `None`" |
| `handoff.md`, `plan/maintenance/45-bench-2027-01.md`, `plan/maintenance/reviews/silent-limitations.md:112` | the release condition and the bench row (the sentences are in `brief.md`); #168 has landed |

## 6. Size, and what becomes hard later

Non-blank lines of the prototype against `main`: production **+261 −44** (Rust +169 −21, Python +92 −23), tests **+1 418 −66** and a 6-line `#[cfg(test)]` hook in uhd-rx. `proto-181.diff` is +10 −5 and +140 −36 of it. Not in it: the texts of section 5 (about 60 lines), 36 new mutation rows and 9 to re-anchor, and the two bench tools (about 110 lines).
Smaller still would be to leave out `cancel` (about 15 lines of Python) or the warning T7 (about 20, and 20 of Rust for the radio's answer). Both were decided in: without the first a stopped segment's request takes the next one's samples in silence, without the second a start waits in silence.

Hard to change after v4.0 (a 4.x change, OV-12d): the two names, "the others keep their instants", the first argument of `Rx.stop`, silence on a second stop. Still open: lifting KL-75, a transmit counterpart, a text for `sdr.stop(b)`.

## 7. Decisions

| # | By | Decision |
|---|---|---|
| 1 | owner, 2027-01-01 | later segments keep their instants; the gap stays; plain `stop()` unchanged |
| 2 | owner | values sent with the stopped start stay set; the help text says so with an example |
| 3 | owner | `sdr.rx.cancel(request)` withdraws one request; `stop(b)` withdraws none |
| 4 | owner | the smaller version first: no new start before the cancelled instant (KL-75), and a bench row (14(ii)); if it passes, ask whether to lift it |
| 5 | owner (review row 7) | a start that waits because of a cancelled start's instant warns, naming the instant and the cause; no warning otherwise; a timed start keeps the one it has today |
| 6 | owner (review row 8) | no fallback for 4.6's second row now; bench row 14(i) on the first bench day; v4.0 is not released before it has passed |
| 7 | orchestrator | a second `stop(b)` is silent; `Rejected` only when `b` reached its scheduled end; #181 is sub-step 0 |
| 8 | this draft | a running `b` is cut, not refused; the names and texts; a copy of `b` is refused; `cancel` on `Output` too, as `request` and `result` are; `cancel` returns what was recorded; no `wait` argument; no transmit counterpart; a Spec cannot schedule it; `sdr.stop(b)` keeps today's `EA-2` error; a `stop_rx` may ask where its start stood (decision 5 cannot be kept without it; added after the three design reviews, read by both plan reviewers) |
| 9 | orchestrator (plan review, P1 to P11) | `stop(b)` waits for nothing; T7 comes once the start is booked; a running `b` is answered with its instant; #181 lands by itself, the rest as one commit |

## 8. What was run, and what was not verified

**Suites** (2027-01-01; each state by itself, six parts, three at a time, each under 5 minutes; tests passed):

| Part | #181 alone | everything |
|---|---|---|
| `ezsdr-radio` and MockRadio; UHD Module; UHD fake device | 1 244; 1 721; 1 246 | 1 249; 1 728; 1 246 |
| Kernel, server and Sinks; acceptance; Python | 1 433; 581; 455 | 1 432 of 1 433; 590; 470 |
| **together** | **6 680 of 6 680** | **6 715 of 6 716** |

Format and clippy are clean in both. The one failure is `kc_36_a_disconnect_signal_does_nothing_for_an_ended_run`, which `handoff.md:50` lists as failing under load: its cause is in `main`'s Kernel and was found (brief 7); it passed in the other state and when run again. After the run one parity test was made stricter, and the acceptance part was run again.
**Before and after, by the same tests:** row 1 of the design review (4.4) 324 of 1 626 interleavings wrong, then 0; row 2 (`begin()`) 2 of 12 stops, then 0 of 24, with two channels too; #181 (4.1) 80 of 80 origins too early and 18 records short, then 0; T7 (1.4) 14 of 4 000 random Sessions on MockRadio waited long in silence while it used what the client knows, then 0 of 5 000 with the radio's answer (a throwaway check, not in the diffs). 20 000 random lines and 2 000 random Replay sequences at each of two rates agree with the independent models. Which wrong lines were shown failing by hand is in the test plan, section 3.

**Differences on `main` seen on the way and left alone:** on a receive stream that nothing reads, MockRadio refuses a second start without `samples` and the UHD Module accepts it; an abort in a running Replay record counts `rx_record_samples` on MockRadio and not on the UHD Module.

**Not verified:** anything on hardware, first of all 4.6's second row; `rules.py`, the gate and the mutation rows (the 45 match, none was run with the tool; the texts of section 5 are not written into the specs); what each Provider does with a planning error of the line (read, not run); two radios in one Session, except for T3; that UHD's extrapolated device time cannot misjudge a stop within microseconds of `b`'s beginning (INFERRED harmless: a plain `Stop` uses the same clock). What P1 to P11 changed has been read by no reviewer yet.
