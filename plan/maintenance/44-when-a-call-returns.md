# When a Python call returns: design

| Field | Value |
|---|---|
| Status | **accepted** (draft 3, 2026-12-28). Fable passed the re-check of draft 2 and Neon did not; what both found is settled here, and what is left goes to failing-first tests. The owner answered the three questions of §15 the same day |
| Covers | what each public call of `python/ezsdr` waits for (§2 to §10), and whether reception begins at `connect` (§11) |
| Builds on | the owner's decisions of 2026-12-28 (§1), [note 42](42-what-python-tells.md) |
| Evidence | VERIFIED = read at file:line, or run. **run**: a prototype client on MockRadio (`x3xx` profile, 1 MS/s, a cable). **fake**: the UHD Module on its fake device. **today**: the unchanged tree. INFERRED = derived. Nothing was run on a USRP |

The prototype is a copy of the tree with §4's event in both Providers and §3's client. It is not part of this change and is not kept.

## 1. The owner's decisions, and what in them does not hold as worded

Decided: (1) an ordinary call returns once it has taken effect, with or without `at`; (2) `wait=False` or `aligned` only books; (3) leaving `aligned` waits for the transmit calls in it; (4) the Kernel does not change, `Stop` gets no `at`; (5) `tx.send(x)` wraps the verb `send`; (6) `capture` waits, `request` books, an instant that cannot be met is an exception.

1. **(5) and (6) do not hold together.** Today a `send` for an instant 1 ms ahead is accepted, dropped by the radio, and only warned of later (today, run). The mark that makes a timed `repeat` start on time or not at all must cover `send` (§6).
2. **(1) loses the data of `rx.start(samples=n)` when taken literally.** If it returned after the first sample, `capture(n)` would time out, and a capture of half would silently begin at sample 3 000 (today, emulated). It returns just before its planned first sample (§5).
3. **(3) is too narrow.** After a block that holds only `rx.start()` and does not wait, `request; send; result` records 0 of the burst's 1 000 samples, with no exception and no warning (run). Leaving the block waits for every call that would have waited outside it (§7).
4. **(4) holds for the Kernel, but Python alone cannot know the effect in every state** (§4). The radio Vocabulary and both Providers gain one event and one parameter.
5. **(6) must not refuse every passed instant.** A receive Replay radio delivers after the recording, so a capture at a passed instant is right there (run, §8).

## 2. The rule

**A call waits for the named milestone of its own Action.** `request`, a call with `wait=False` and a call inside `aligned` only book.

"Is out" means that the radio took the sample for that instant. Another call, a component, a device fault or a longer path can still change what is heard, and whether the next call is accepted. What the radio learns later stays a warning (note 42).

The text for the README and the docstrings:

> **When a call returns.** When what it asked for has happened and, on a short cable, has reached the receiver:
>
> | Call | It returns |
> |---|---|
> | `tx.repeat(x)`, `tx.switch(x)` | when the first sample of `x` is out. `x` repeats until `tx.stop()` |
> | `tx.send(x)` | when the last sample is out. `x` is sent once |
> | `tx.stop()` | when nothing more comes out. It cuts inside a period and cancels what was booked |
> | `rx.start()` | when the stream receives. A running one must be stopped first |
> | `rx.start(samples=n)` | just before the first of its `n` samples. Then the stream stops by itself |
> | `rx.stop()` | at once. Nothing is received until the next start; one booked for later stays booked |
> | `rx.capture(n)` | with the next `n` samples, counted from the call. `CaptureTimeout` if the stream is stopped or stops too early |
> | `rx.request(n)` | at once. It takes the same samples; `rx.result(r)` waits for them |
>
> Stopping an idle stream does nothing. The `tx` calls, `rx.start` and `aligned` return at once with `wait=False`.
>
> **How soon.** Without `at`, an idle stream starts about 5 ms after the call (on an X310; `rx.start` 10 to 15 ms). `switch` takes 12 ms or more, until a period of the old waveform ends.
>
> **What must coincide goes in one block:**
>
> ```python
> with sdr.aligned(sdr.after(0.05)):
>     sdr.tx.send(x)
>     r = sdr.rx.request(len(x) + 100)
> y = sdr.rx.result(r)
> ```
>
> Its calls only book; all begin at that instant, also on several radios (`sdr.radio(name)`): a Session has one clock. Leaving the block waits for its starts and sends, not for its requests. A capture after the block begins after those starts and sends, so request inside what you need from their first sample on. The 100 extra samples are for the path's delay.
>
> **`at=t`** on `repeat`, `send`, `rx.start`, `capture` or `request` names its instant. A `t` that has passed is an error (except for a capture on a receive Replay radio or behind a component, §8). `tx.repeat(x, at=t)` returns after `t`, so the next line cannot use `t` again.
>
> **When a value can change.** Gain (in dB), frequency and antenna change only while the stream is at rest, else the change is refused. A receive stream runs from `connect` until `rx.stop()`, a transmit stream from `repeat` or `send` until `tx.stop()` or the `send`'s end. So `sdr.tx.stop()`, then `sdr.tx.repeat(x, gain={0: 10})`; `sdr.rx.stop()`, then `sdr.rx.start(gain={0: 20})`.
>
> **A radio connected with receive Replay** receives nothing by itself. `rx.start(samples=n)` records, and `rx.capture(n)` reads that recording, asked before the recording begins: on the next line, or with `request` in the same block. A capture that comes after a call that waited raises `CaptureTimeout`.

## 3. Every public call (a)

| Call | Returns | `wait` |
|---|---|---|
| `connect(...)` | 1 ms after T0 when a receive stream of a host radio began there, else at T0 (run). Today a first capture starts at sample 0 and holds the 24 zeros of KL-47 (run) | no |
| `tx.repeat`, `tx.switch` | the first sample of the new waveform is out | yes |
| `tx.send(x, at=None, *, wait=True, frequency, gain, antenna)`, new | the last sample is out, and the gap that a radio keeps behind a burst has passed (§4) | yes |
| `tx.stop(*, wait=True)`; `sdr.stop(target, *, wait=True)` of a radio or a transmit stream | nothing sent before it is on the air any more, and the stream takes the next start (§4); for a radio, on its slowest stream. An idle stream takes as long: the client cannot tell it apart safely | yes |
| `rx.stop()`; `sdr.stop(target)` of a receive stream, a component or an output | at once, there is nothing to wait for | no; `sdr.stop` takes it without effect |
| `rx.start(at=None, *, wait=True, ...)` | the first sample has arrived | yes |
| `rx.start(samples=n, ...)` | the radio's declared command lead before its planned first sample: 5 ms on `x3xx`, 0 on `ideal` | yes |
| either, of a stream that nothing reads or that has no channel | at once: it receives nothing (run, fake) | yes |
| `capture`, `result`, `pieces` (stream and `Output`) | with the samples, or raises; `timeout` as today | no |
| `request` (stream and `Output`) | the recorder has the request | no |
| `rx_channels[c].gain = v` and the like, `sdr.set` | the radio has taken the value for the next start; a component's value with `at=` is only booked, as today | no |
| `sdr.aligned(at, *, wait=True)` | at its end: §7 | yes |
| `sleep`, `wait_until`, `wait_for`, `run`, `close`, `sdr.stop()` of the Session, `ezsdr.run` | as today | no |
| every other: `submit`, `events`, `read`, `after`, `now`, `next_at`, `next_pps`, `effective`, `radio`, `output`, `waveform`, `samples`, those of `RunResult` | as today: they send, read or compute, and wait for no effect | no |

- After its milestone a call waits 1 ms more (`SETTLE`; its length is not promised), so that a receiver on a short cable has heard it: the path is 45 samples on `x3xx`, whose lowest transmit rate is 1 MS/s, none on `ideal` (run), and 44 on the bench (`plan/phase7/bench-results.md:91`). A longer path, or an `Output` behind a slow component, is the caller's to wait for. `rx.start(samples=n)` does not wait it: its milestone comes before the start.
- Return values do not change: the log entry. `wait` is a `bool`, by keyword only. `rx.stop` does not take it; splitting the shared method costs 5 lines. A waiting start costs two more requests (`repeat` 8 instead of 6, run).

## 4. How the client knows (b)

**A computed time is short in ordinary states.** From the reply and the declared times an untimed `repeat` starts 5 ms on, so a client would return after 6 ms:

| State | A client that computes returns after | The effect comes after | Evidence |
|---|---|---|---|
| `repeat` behind a booked `send` that ends at 90 ms | 6 ms | 90 ms | run |
| `switch` of a repeat with a 40 ms period | not known if a component started it | 39 ms | run |
| `repeat(x, frequency=f)`, the LO locks after 40 ms | 6 ms | 43.2 ms | fake |
| `rx.start(frequency=f)`, the LO locks after 40 ms | 15 ms | 51.9 ms | fake |

So **the radio answers the Action with an event, when asked.** Rejected: an event only when a start moved (silence proves nothing); turning an untimed call into a timed one (a busy stream then refuses what works today, RM-15); polling `status` for a new SampleClock (a 2 ms segment came and went between two polls, run; a burst has no clock).

**The event** (draft of RM-44, the next free number):

- **Asking.** A `send`, `start_repeat` or `start_rx`, also a component's, may carry `radio.report_start`: `true` asks, `false` is the same as leaving it out, and anything else is refused at receipt. It is read apart from the start mark (§6) and `radio.rx.samples`, and may stand beside them (run).
- **The answer** is `radio.START_RESULT { action, outcome, at? }`, severity `info`, reaction `continue`. Its source is the radio's node and its time the instant of the answer, as for `radio.COMMAND_REJECTED`. `at` is the first sample's instant on the primary root, rounded up.
- **One answer for each Action that asks,** while the Run lives; else the caller gets `RunEnded`.
- **The answer comes last, on every path:** after the refusal, if the start was refused, and after `DEVICE_LOST`, if the device was lost. Only `planned`, given at the receipt, comes before what may still happen. Every refusal of an Action that asked names it. `refused` is emitted before the Provider has finished the Action (*producer obligation*, MA-14b).
- A reader treats an outcome it does not know as `uncertain`, so a later version can add one.

| `outcome` | Meaning | `at` |
|---|---|---|
| `started` | The device took the first samples for `at`; on Replay every port took its play and its first continuation. Or it delivered the first usable block, also one that a full `block` link then discards | yes |
| `planned` | A receive start answered at its receipt: one with `samples`, or one on a stream that nothing reads or that has no channel. No other answer follows | the planned instant; none when there is nothing to receive |
| `refused` | Refused before it was booked | no |
| `not_started` | Booked, and ended with nothing handed over | no |
| `uncertain` | Ended by a failure after which nobody knows whether anything went out | no |

A caller must tell three apart: started, not started, not known. `planned` is there because a plan is no fact, and `refused` because only there the client sets the values back (§9).

**One state per Action.** The Vocabulary crate holds, for both Providers, a map from the asking Action to *received*, *booked* or *in doubt*, apart from the booking, the configuration object and the device's attempts: none of them answers by being dropped or moved. Whoever begins or ends a start says so by its Action; a second word finds nothing. In the UHD Module, whoever ends a start takes it out of the map in the section of the streams lock in which it ends, and sends the answer itself, outside the lock (UR-25):

- **a `Stop`:** on releasing the lock. No thread will see a start that a `Stop` takes out of the plan;
- **a refusal:** after emitting the refusal;
- **a loss:** the section that marks the device lost takes every open start, and they are answered after `DEVICE_LOST`.

**Where today's code would break this.** These paths of the UHD Module (`provider/`) release the lock first and emit the refusal or `DEVICE_LOST` later, so an answer sent at the release would overtake it: `core.rs:1350`, `rx.rs:540`, `tx.rs:697-711`, `1490-1584`, `replay/tx.rs:624-633`, `733`, `1524`. These refusals name no Action: `rx.rs:650`, `684` (a restart that fails while its start is open), `tx.rs:440`, `710`, `804`, `887`, `1103`, `1107`, `1584`. On MockRadio a loss cancels the bursts inside the step that fails (`crates/ezsdr-mock-radio/src/lib.rs:3298-3301`), and the Kernel emits `DEVICE_LOST` only after that step (KC-30); so the Provider answers in one more step at the same instant (run).

What ends a start that has not begun (fake, unless marked; what applies to MockRadio also run there):

| What happens | Told, in this order |
|---|---|
| refused at its receipt | refusal, `refused` |
| a `Stop` before its first sample or block, also while its LO locks, or at its origin | `not_started` |
| a transmission is found late at dispatch (§6), its LO never locks, or Replay refuses a play before any port has taken one | refusal, `not_started` |
| a device error on the first send, or Replay refuses a play after a port has taken one, be it that port's own continuation | refusal, `uncertain` |
| a switch whose repeat breaks off before the boundary (UHD Module; today only a note in the Manifest, `tx.rs:1372`; the refusal is not built) | refusal, `not_started` |
| the burst's own late policy drops it; never one of the Easy API, which marks every timed burst (§6) | `radio.TIME_ERROR`, then `refused` at its receipt, `not_started` at dispatch (MockRadio run by Fable, else read) |
| the configure of a receive start is refused | refusal, `not_started`; with `samples` it was `planned`, then the refusal |
| the device is lost, and a Policy lets the Session go on | `DEVICE_LOST`, `uncertain` for each open start |

**Two gaps of today are closed with it,** or a caller would wait for ever:

- The UHD Module declares a receive stream lost after 1 s of silence, but only when a receive call times out (`provider/rx.rs:585-589`, `699-714`). A device that reports nothing but errors, or delivers nothing but samples the Module cannot use, holds the caller for ever. The 1 s will count **from the first result without a usable sample**, whatever that result is, and a usable block ends the count (fake: seven kinds of result, each lost after 1 s; a host that stood still for 2 s is no loss).
- A start that reaches a lost device is dropped without a word (`provider/control.rs:405-412`; today, run and fake), and one that meets the loss under the lock is booked behind the end, where nobody answers it (`556-593`). Both Providers will refuse either by name (run, fake).

**On request only:** a component's own switches would otherwise fill the 1 000 events of the kind and give a false `RecordBoundWarning`. A Session's answer, sent with the Kernel's `emit_answer`, uses none of them; a component's does (RS-34b, `crates/ezsdr-kernel/src/event.rs:499`, `577-592`; twelve waiting repeats with a bound of 3, run). The hot path gains one map lookup at a burst's first send (not measured).

**Two effects need no event.** Both ends include the gap `g` = max(3, ⌈15 µs × rate⌉) samples that a radio keeps behind a short burst (RM-15, `crates/ezsdr-radio/src/staging.rs:266`); without it the next burst, timed at the instant the call returned, was refused on `ideal` at 500 S/s (run).

- **The end of a `send`** is its instant plus max(n, 4) + `g` samples for a burst of up to 32, and n + 4 for a longer one. A value and another burst, timed or not, were taken right after it, also at 1 kS/s and with one sample (run).
- **The end of a `Stop`** counts from the reply, which comes after the Provider has booked it (EA-11). A host radio is free after `tx_in_flight_ns` and 32 + `g` samples: one of rounding, 31 more of a short burst that was already handed over whole, and the gap (`staging.rs:431`). That covers the five samples RM-16 keeps before the next value. On Replay it is `tx_issue_lead_ns`, `tx_in_flight_ns` and `tx_stop_held_samples` + 1 samples (RM-40). With `SETTLE`: 11.05 ms on `x3xx`, 90.8 ms on Replay, 36 ms on `ideal` at 1 kS/s; a value, a `send` and a `repeat` timed at that instant were taken on `ideal` at 500 S/s, 1 kS/s and 1 MS/s (run).
- **A Replay Stop that the device does not confirm** leaves the radio unusable (KL-58 d). Today nobody is told until the next `repeat` is refused. The UHD Module is to send a `COMMAND_REJECTED` of kind `stop`, so that `stop` or the next call that waits warns (a few lines, not built).

## 5. `rx.start` (c)

The test is which choice gives wrong samples without a sign. Each program runs after `rx.stop()`, with n = 20 000. "Burst" is the number of its 1 000 samples in the capture (run or emulated).

| Program | Only books (as today) | Returns while receiving | Returns one lead before |
|---|---|---|---|
| `start(gain); capture` | 24 zeros at its head | **right** | 24 zeros at its head |
| `start(gain); request; send; result` | burst 0, silent | **1 000** | 1 000 |
| `start(samples=n)`, then `capture(n)` or `capture(n / 2)` | right | `CaptureTimeout`; begins at sample 3 000, silent | **right** |
| `start(samples=n); request; send; result` | burst 0, silent | `CaptureTimeout` | **1 000** |
| `start(samples=n); send; capture(n)` | burst 0, silent | `CaptureTimeout` | **`CaptureTimeout`** |

**Choice (bold): without `samples` it waits until it receives. With `samples` it returns one command lead before its planned first sample.** One lead is the right distance: the next line can still ask for sample 0, and an untimed burst, which starts at least that lead later, falls into the segment. It is the lead that the profile declares: on `ideal` it is 0, so there the call returns at the first sample's instant and the next line gets no head start. It still finds sample 0, but only because simulated time stands still between two calls (run). "Just before the first sample" for every start would be simpler, but it keeps the 24 zeros, and with a slow LO it is 38 ms early (fake).

**With `samples` this is a chance, not a guarantee:**

| After `start(samples=20000)` has returned | `capture(20000)` | `capture(5000)` | Told |
|---|---|---|---|
| the next line comes 10 ms later (a loaded host, a slow connection) | `CaptureTimeout` | from sample 5 000 | no |
| on `ideal`, the next line comes 1 ms later | `CaptureTimeout` | from sample 1 000 | no |
| a component stops the segment before it, so it begins 15 ms earlier (RM-25) | `CaptureTimeout` | from sample 10 000 | no |
| it was in a block with a `send`, and the capture comes after the block | `CaptureTimeout` | from sample 2 004 | no |
| its LO locks so late that the first sample comes 32 ms after the plan (fake) | raises: nothing was recorded. Of a segment of 100 000: from sample 32 000 (INFERRED) | the same | a warning (`LATE_COMMAND`) |

So for exactly its first samples the documented form is `aligned` with `start(samples=n)` and `request(n)` inside: whole, from sample 0 (run). The stream has to be at rest, and the instant at least the receive start lead ahead (15 ms on `x3xx`); a nearer one raises `CaptureGap` (Fable, run). On `x3xx` the first 24 samples are the zeros of KL-47. Two finite starts in a row and then their captures raise, unless the starts say `wait=False` (run).

## 6. `tx.send` (d)

- It sends `x` once, at an exact length: 1 000 of 1 000 samples (run). It takes `at`, the values and `wait` as `repeat` does.
- **It returns after the last sample.** After the first, `send; capture` would hold silence for a short `x` and the rest of a long one, with no sign.
- **Without `at`** it takes the first free place it fits in: behind a burst that plays, but before one that is booked further ahead (RM-15). That later burst still holds the stream's values. During a repeat it is refused.
- **An instant that cannot be met raises,** at the receipt and also when the burst is found late at dispatch (run, fake). For this the on-time mark of RM-13 is allowed on a finite burst. Its name, `radio.repeat_operation = "on_time"`, no longer fits. **Proposed: `radio.tx.start = "on_time" | "switch"`,** beside `radio.rx.samples`. The old name stands in 40 lines, tests included; Manifests record it, so after the freeze it stays.
- When the burst is cut short, `send` still returns at the planned end. A cut by the device is told by today's `TransmitWarning`; one by a component's `Stop` is not told.
- A Replay radio refuses it, with what to do instead (§10).

## 7. `aligned` (e)

- **Leaving the block waits for each call in it that would have waited outside,** on every radio, and the latest decides. Two simulated radios shared the Session, its clock and the block (run). On hardware a Session has one radio, and several USRPs are one radio with more channels (UR-5a, UR-6). One loop gathers the answers and raises at the first start that failed. The other calls stay booked: with `b` stopped before the instant, the exit raised at once and `a` stayed booked (run).
- **What must be recorded from its beginning is requested inside the block.** After the exit, the first samples of a finite start in it are gone (§5).
- A block with only requests waits for nothing, and so does `sdr.aligned(at, wait=False)`, also when a call in it says `wait=True`. `wait=False` on one call takes that call out of the wait.
- An explicit `at=` inside keeps its own instant, as today, and is waited for. A `switch` takes the first period boundary after the block's instant, as today (run).
- An exception inside the block is raised at once, without waiting. What was booked before it stays booked; `stop()` ends it (run).
- **`sleep`, `wait_until`, `wait_for` and `run` inside a block are refused.** Today they are accepted and can move the Run past the block's instant (`run` only once a hardware Session may have a child Run, KC-37a). `capture`, `result`, `pieces`, `stop` and assignments are refused today already.

## 8. Waits with no end, and exceptions (f)

| State | What the caller gets | Evidence |
|---|---|---|
| an `at` far ahead | it waits as asked: 20 s ahead returned at 20.001 s. The docstring names `wait=False` | run |
| the start is refused, at once or later; or a `Stop` of a component or a raw `submit` reaches it before its first sample | `Rejected` with the radio's reason; or that a stop reached it | run, fake (events) |
| `uncertain` | `Rejected`: it is not known whether anything went out. The client never says that nothing did | run (loss), fake |
| `rx.start(samples=n)` is refused after it has returned | the capture raises, and a warning names the reason | fake (events) |
| a timed `repeat` is found late only at dispatch | it returns after the real start, whole periods after `at`, with a `TransmitWarning` (RM-14, as today) | INFERRED |
| the Session ends meanwhile; Ctrl-C | `RunEnded`; `KeyboardInterrupt`, and the Session has ended, as in every waiting call today | run |

**No `timeout`.** Every start that asks is answered or the Run ends (§4), so the only long wait is the caller's own `at`. The server's `wait_for` needs an end: the client names the far end of the clock.

**A passed `at`** (question 2). `repeat(x, at=t); capture(n, at=t)` is the pair that four examples use. `repeat` now returns 1 ms after `t`, and the capture would be right or `CaptureGap` depending on where `t` falls in a 2 ms block: 5 and 5 of ten phases (run). `a.rx.start(at=t); b.rx.start(at=t)` would start `b` 13 ms late, with a warning whose advice, "ask further ahead", does not help (Fable, run). So the client refuses it before anything is sent:

- for `request` and `capture` **whose samples come straight from a host radio**, whichever object is called: `sdr.rx`, or `sdr.output(name)` of its recorder. Not on a receive Replay radio, nor on an output behind a component: their samples can still come;
- for `rx.start(at=)` on every radio. `tx.*` keeps the radio's own refusal (RM-14);
- against the instant of the last reply, which catches the pair always: the call before it has just waited. An instant on any SampleClock of the Session's root is converted exactly. A clock the client does not know is looked up once, and then goes to the server as today.

On hardware `sdr.now` has passed when the next call arrives (INFERRED), so `capture(n, at=sdr.now)` works only in simulation. The text and the docstring of `now` name `sdr.after`.

A start that has not passed but is too close stays the warning it is today.

## 9. `wait=False`, and values set before a call (g, h)

- **One boundary for the values a call brought: the booking of its start.** Before it a failure sets them back and nothing has started: a refused value, a `CoercionWarning` turned into an exception, a start refused at its receipt. After it they stay, whatever happens. The radio's answer tells which side it was. The submit reply cannot: a fast refusal at dispatch is already in it (EA-11, `crates/ezsdr-server/src/lib.rs:757-789`), so today the same failure can end either way (INFERRED).
- **So whenever the reply holds a refusal, the client reads the answer,** also with `wait=False` and in a block, and sets the values back only on `refused`. It does not wait long: the answer follows the refusal. A refusal by the Kernel has no answer and sets them back. After `planned` they stay, and the refusal is a warning, in the reply or later.
- **A receive start refused after its booking** (its LO never locked) leaves the stream streaming: it takes the next start only after `rx.stop()` (RM-21; fake). The text says so.
- **`wait=False`.** Every start of the Easy API asks, also a booked one, so `tx.wait(entry)` can come later. A booked call that fails later is told by note 42's warnings; one that the caller's own `stop()` cancels says nothing, as today.
- **More calls tell.** `repeat`, `switch`, `send`, `start`, `stop` and leaving a block now wait, so they also give pending warnings (EA-16d). One turned into an exception there comes after the effect: the signal plays and the values stay. `EzsdrWarning`'s docstring says so.
- The new waits keep an event cursor of their own: an early answer to another call of the block is not lost, and a refusal that raised is not warned of again.
- **The LO.** `repeat(x, frequency={0: f})` returns after the lock (fake). With `at` or in a block the lock has to fit in the lead (KL-73); if it does not, a `send` raises, and a `repeat` starts whole periods later with a warning.

## 10. Texts

| When | Text |
|---|---|
| a `send` or `repeat` whose instant cannot be met | today's text, with "transmission" for "repeat" |
| `send` during a repeat | `this transmit stream already has a transmission playing or booked: sdr.tx.stop() ends a repeat (...)` |
| `send` on a Replay radio | `this radio transmits from its memory (tx_replay), which can only repeat: use sdr.tx.repeat(x) and sdr.tx.stop(), or connect without tx_replay to send an exact length (...)` |
| `not_started` without a refusal: only a `Stop` ends a start of the Easy API so | `a stop reached sdr.tx before its first sample: this call started nothing` |
| `uncertain` | `it is not known whether any of this call went out: sdr.tx.stop() before the next (...)` |
| a receive start refused after its booking | the radio's reason, then `call sdr.rx.stop() before the next sdr.rx.start()` |
| a passed `at` | `the instant asked for passed 1.000 ms ago, and nothing was booked: a call waits until what it asked for has happened. Put the calls that share an instant into one block, with sdr.aligned(sdr.after(0.05)): ..., or give a later one, sdr.after(...) rather than sdr.now`; for a capture also `(inside the block use request, and result after it)` |
| `sleep` and the others in a block | `sleep waits, so it is refused inside aligned, whose calls only book: call it after the block (EA-16)` |
| `rx_channels[0].gain = 5` while receiving | `give it to connect, rx={0: ezsdr.Stream(0, gain={0: 5})}, or call sdr.rx.stop() and then sdr.rx.start(gain={0: 5}) (...)` |
| `CaptureTimeout`, one more sentence | `If a call between start(samples=...) and this one waited, put them into one block and ask with request` |

## 11. Reception from `connect`, and a gain on a running stream (k)

**Reception keeps starting at `connect`.** The owner asked how it looks beside a transmit stream that is silent until `repeat`. The box says it as one rule for both: a stream runs or is at rest, and values change at rest. The other ways were emulated, and each is wrong somewhere without a sign. When an assignment restarted the stream, a component heard 10 of 18 frames. When the stream started at its first use or only by `start()`, it heard none of the 12 before that. With reception only during a capture, two captures at one setting differed by 170° in phase, because every receive start retunes and draws a new LO phase (KL-3).

An idle stream costs 4 bytes a sample on the link, 800 MB/s at 200 MS/s. `ezsdr.Stream(0, start=False)` can come later.

**A timed gain (owner, 2026-12-28): left until someone needs it. With calls that return after their effect, an untimed one should be enough.** The untimed one is `rx.stop()` and `rx.start(gain=)`: 17 ms a step and a new phase each time (164°, 51°, −154°, −78° for one constant; without the restart 177.4° four times, run). An untimed gain **on the running stream** does not exist; emulated, it took 2 ms a step and kept the phase (question 3).

What must hold at the freeze, so that either can come under a radio minor:

1. **`gain_db` keeps the class `cold`.** A component states the class of a value it sets, and the Kernel refuses one that is not the declared one (RS-52, `crates/ezsdr-kernel/src/coordinator/admission.rs:105-119`).
2. **RM-25 promises less for the gain only.** Today "a segment's frequency, gain and antenna are the values its `start_rx` took". Write: "a segment's frequency and antenna are the values its `start_rx` took; its gain begins as that value, and nothing changes it in this version". MR-27's `values` are already worded as those taken at the booking.
3. **RM-21's refusals stay:** a value on a running stream, and a value with an `at`. OV-12a names RM-21 as a refusal lifted under the radio's own version.
4. **The live gain comes as a key of its own with its own class,** rather than a verb: "parameters change only through declared update classes" then holds, UC-1 to UC-6 already define the classes it can take (`design/05-module-api.md:234-246`), and UC-3 stays as it is. `gain_db` goes on meaning "for the next start", also while a finite segment runs, so the gain then stands in two keys of `effective`. RM-21's "no other radio key has one" gets "in this version".

How a component learns of a live gain is that feature's own design and no condition of the freeze. One route is open: an optional member of `BlockHeader`, a type that may grow in a Kernel minor (OV-12c; `crates/ezsdr-kernel/src/stream/block.rs:137-165`, `crates/ezsdr-kernel/tests/kernel_surface_shapes.txt:439-446`). The unused flag bits are closed, for `SampleBlock::new` promises to refuse them (OV-12a, condition 5; `block.rs:100`, `247`).

## 12. What changes (i)

**Existing scripts that silently mean something else:**

- `repeat(x); capture(n)`: no leading 5 ms of silence. `switch` and `stop` before a capture: no old waveform, no tail. These three are the purpose.
- Two untimed `repeat` calls on two streams start about 6 ms apart, not almost together. `aligned` is the way.
- `repeat(x, at=t); capture(n)` begins after `t`. A call with a far `at` blocks until then.
- `start(samples=n); repeat(x); capture(k)` begins after the repeat, about 1 ms into the segment. A capture right after `connect` or `rx.start()` begins at least 1 ms into it.
- Run times, event lists and Manifests change: one `radio.START_RESULT` for each start of the Easy API.

**Loud:** a pair with one `at`; `capture(at=sdr.start_instant)` after `connect`; `rx.pieces(rx.request(n, at=t))` at a passed `t`, which today returns what came later, with a warning; waits and `run` inside `aligned`; queued finite starts.

| Where | What |
|---|---|
| `python/examples` | the pairs become a block: `timed_loopback.py:35-37`, `ofdm_ber.py:104-106`, `simulation_then_hardware.py:52-54`, `replay_capture.py:34-37`. **The edited files run on today's client too, with the same results** (run, all four). The sleeps go in `cfo_estimate.py:36`, `gated_frames.py:87`, `timed_loopback.py:42` |
| `README.md:23-35`, `python/examples/README.md:28-29, 48-49, 54-57`, docstrings of `python/ezsdr` | the box of §2; the sweep loses its two sleeps |
| `design/16` | EA-16's table (`send`, `wait`, `aligned`), a new EA-16i (the rule), EA-16b, EA-16c, EA-16d, EA-17, a new EA-17j (a passed instant), EA-19 |
| `design/07`, `schemas/radio/start_result_payload.v1.json` | RM-10 to RM-14, RM-20 and RM-22 (the payload), RM-21 and RM-25 (§11), the new RM-44. No version bump and no change-log entry before the freeze |
| `design/09`, `design/18` | when each Provider answers; UR-14, UR-17, UR-26, UR-29, UR-39 |
| `KNOWN_LIMITATIONS.md` | KL-13, 22, 35, 41, 47, 58, 66, 72, 73: workarounds that name a `sleep`, or a wait the client now does. No entry is added |
| `plan/phase8c/tools/bench_8c3.py` | 119-121, 166-170, 297-303, 348-352 |
| Tests | Python: 27 of the 90 that use these calls (run by name), 9 of them at a passed instant, 8 that pin messages or parameters. Rust: 13, among them the lists of event kinds, three on Actions after a loss and two on the 1 s of silence |

## 13. Fixed by v4.0, and left for later (j)

**Cannot be changed afterwards:**

- that `wait` is `True` by default and `aligned` waits, and the milestone of each call in §3: `send` returns at its planned end and the gap behind it, `start(samples=n)` one declared command lead before a planned sample, `stop` after the whole bound;
- that a later refusal raises `Rejected` from the call that waits, and the boundary at which values stay (§9); what is refused inside a block, and that its end raises at the first failed start and leaves the rest booked, requests too; where a passed `at` is refused;
- the names `send`, `wait`, `radio.report_start`, `radio.START_RESULT` and `radio.tx.start`; the five outcomes, the event's source, time and `at`, one answer for one Action, after the refusal that names it and after `DEVICE_LOST`; that an unknown outcome is read as `uncertain`;
- that a value given while a finite segment runs is for the next start; reception from `connect`.

**Not promised:** the length of the 1 ms after a milestone, and the times named in the box. **Can be added:** `tx.wait(entry)`; `timeout=`; `switch(x, at=)`; `run` inside a block; a warning when a booked call is cancelled; a live and a timed gain (§11); `Stream(start=False)`.

## 14. UX check

Each text of §10 says what to call instead, before the rule number. A gain sweep is `stop`, `repeat(gain=)`, `capture`, with no sleep; recording a burst is the four lines of the box. No limitation is added, and several entries of §12 lose their workaround.

**Blind prediction.** Two readers who had seen only draft 2's box were both right in outline on all ten programs. The box now also says what they asked for, at the same length. In the programs `x` has 1 000 samples of amplitude 0.5, `a` 8 000 of 0.4, `b` 1 000 of 0.1; 1 MS/s; a cable. The third column is what the prototype did, again with this draft's client (run).

| # | Program | Result |
|---|---|---|
| 1 | `t = sdr.after(0.05)`; `sdr.tx.repeat(x, at=t)`; `y = sdr.rx.capture(5000, at=t)` | `Error`: the instant passed 1.000 ms ago |
| 2 | `sdr.rx.stop()`; `sdr.rx.start(samples=20000)`; `sdr.tx.send(x)`; `y = sdr.rx.capture(20000)` | `CaptureTimeout` |
| 3 | `sdr.rx.stop()`; `with sdr.aligned(sdr.after(0.05)):` `sdr.rx.start(samples=20000)`; `sdr.tx.send(x)`; `r = sdr.rx.request(20000)`. After it `y = sdr.rx.result(r)` | 20 000 samples, the burst from 45 to 1 044 |
| 4 | `sdr.rx.stop()`; `t = sdr.after(0.05)`; `sdr.tx.send(x, at=t)`; `sdr.rx.start(at=t)`; `y = sdr.rx.capture(5000)` | `Error` at `rx.start`: passed 2.004 ms ago |
| 5 | `r = sdr.rx.request(1000)`; `sdr.tx.send(x)`; `y = sdr.rx.result(r)` | 1 000 samples, silent |
| 6 | `sdr.tx.send(x, wait=False)`; `y = sdr.rx.capture(10000)` | the burst from 5 045 to 6 044 |
| 7 | `sdr.tx.repeat(a)`; `sdr.tx.switch(b)`; `y = sdr.rx.capture(3000)`; `sdr.tx.stop()`; `sdr.tx.stop()`; `z = sdr.rx.capture(3000)` | `y`: 0.1 in all 3 000. `z`: silent |
| 8 | `sdr.tx.repeat(0.1 * x)`; `y = sdr.rx.capture(1000)`; `sdr.tx_channels[0].gain = 6`; `z = sdr.rx.capture(1000)` | `y`: 0.05 in all 1 000. Then `Rejected` at the assignment |
| 9 | on radios `ra` and `rb`, `ra`'s transmitter cabled to both receivers: `with sdr.aligned(sdr.after(0.05)):` `ra.tx.send(x)`; `qa = ra.rx.request(1000)`; `qb = rb.rx.request(1000)`. After it `y = ra.rx.result(qa)`; `z = rb.rx.result(qb)`; `w = rb.rx.capture(1000)` | `y`, `z`: the signal from sample 45 on. `w`: silent |
| 10 | the same radios: `ra.rx.stop()`; `rb.rx.stop()`; `t = sdr.after(0.05)`; `ra.rx.start(at=t)`; `rb.rx.start(at=t)`; `y = rb.rx.capture(1000)` | `Error` at the second start: passed 1.999 ms ago |

## 15. Questions for the owner

**Answered (owner, 2026-12-28):** 1 yes; 2 yes; 3 no, after v4.0 (Issue #176).

1. **Does `rx.start()` wait until the stream receives, `rx.start(samples=n)` return just before its planned first sample, and leaving `aligned` wait for starts too?** Recommended: yes. For `samples` no choice is safe in every case: waiting always loses the first samples, only booking loses a burst sent next without a sign, and returning early loses samples when the next line comes later than the radio's command lead (5 ms on an X310, 0 on the `ideal` profile; without a sign if the capture is short) or the LO is slow (told). For exactly the first samples the block is the documented form (§5).
2. **Is a passed `at` an error for `capture`, `request` and `rx.start`?** Recommended: yes. For `rx.start` on every radio; for the other two wherever the samples come straight from a host radio, which keeps none for later, so not with receive Replay or behind a component. The old pair `repeat(at=t); capture(at=t)` then fails at once with what to write instead, where it would work about half the time (§8). `connect` returns 1 ms after the Run's start, so `capture(at=sdr.start_instant)` fails too, and no ordinary call reaches that first millisecond any more.
3. **Shall v4.0 have a gain that changes on a running receive stream?** Recommended: no. Without it a gain step costs a stop in either direction: receiving, `rx.stop()` and `rx.start(gain=)`; transmitting, `tx.stop()` and `tx.repeat(gain=)`; each 17 ms and a new phase (run). That is enough for a sweep of levels, not for an automatic gain control or for comparing phases across gains. With it v4.0 needs a design of its own (what a capture, a component and the Manifest are told, what it means in a finite segment), about 150 lines of Rust (INFERRED) and a bench session for the settling time, phase step and delay of each board, none of which is known. It can come after v4.0, as a second gain key beside today's, without breaking anything (§11). If you left out the timed gain because you count on an untimed one on the running stream, say so now.

**Settled here, and open to your veto:**

- `send` returns at its end; `sleep`, `wait_until`, `wait_for` and `run` are refused inside a block; the name `radio.tx.start`.
- A hardware Session ends as a lost device also when a receive stream brings no usable sample for 1 s, only errors. Today only silence ends it (§4).
- `tx.stop()` takes 11 ms on an X310 and 91 ms with transmit Replay, on an idle stream too.
- When nobody knows whether a start went out, the call raises `Rejected`, though nothing was refused; the text says what is not known (§10).
- Each start of the Easy API leaves two more entries in the Manifest: `radio.report_start` in the action log and one `radio.START_RESULT` among the events.

## 16. Build plan, tests, size

**Steps:** (1) the examples to the block form, green with today's client; (2) Vocabulary and MockRadio: the event, the parameter, the state, the mark on `send` with its new name; (3) UHD Module: transmit, receive, Replay, the order and the names of §4, its two gaps, the refusal of a cancelled switch, the report of an unconfirmed Stop; (4) client; (5) texts, KL entries, `bench_8c3.py`, RM-25. Steps 2 to 4 are risky (identity, lifecycle, the fake and hardware boundary): a test plan first.

| State | Assertion | Without the change |
|---|---|---|
| `repeat`, then `capture`; `stop`, then `capture` | all signal; all silence | silence; signal |
| gain sweep without `sleep`, on `x3xx` and on `ideal` at 1 kS/s | each step hears its own gain | `Rejected` at the second step; on `ideal` also with a bound without its samples |
| a burst timed at the instant `stop` or `send` returned, on `ideal` at 500 S/s and 1 kS/s; the `stop` just after a 32-sample burst began | taken | refused, when the bound lacks the gap `g` |
| `repeat` behind a booked `send`; `switch` of a 40 ms period | returns 1 ms after its own first sample | 85 ms early; the old waveform in the capture |
| `send` of 1 and 1 000 samples, then a value; `send(at=1 ms ahead)`; one found late at dispatch (fake) | the exact length, the value is taken; `Rejected`, no `TIME_ERROR`, no warning at `close` | no `send`; accepted, then a warning |
| each row of §5's two tables; `start(samples=n); capture(n)` on `ideal`, also with one `at` for both | the outcome written there, the silent ones too; whole from sample 0 | the other columns; `CaptureTimeout` when the 1 ms is added |
| each row of §4's table of ends, both Providers, with a loss between a refused start's release of the lock and its refusal; asked starts, stops, switches and losses in random order against a model of §4's states | the events in that order, each refusal with its Action; one answer for each asked start, none for an unasked one, none under the streams lock. At each release of the lock every open Action is held by a booking, a segment or a thread | an answer before its refusal, a missing or second one, or a hang |
| MockRadio: a loss while a start is open, under a Policy that goes on | `DEVICE_LOST`, then `uncertain`, both at the loss's instant | the answer first; or a Run that goes on to the end of its clock |
| an LO that locks after 40 ms, transmit and receive (fake) | the answer names the device's real first sample | the plan, 38 ms early |
| each kind of receive result without a usable sample, for 1 s; a host that stood still for 2 s; a start after a loss, and one that meets it under the lock | lost; not lost; refused by name | waits for ever; a healthy stream lost; dropped in silence (today) |
| Replay (fake): each play of two ports refused in turn; `stop` 4 ms before an issued start; a Stop not confirmed | `not_started` for the first play only, else `uncertain`; silence after `stop`; a refusal of kind `stop` | `not_started` with a port playing; 3 ms early; nothing told (today) |
| one failure before and behind the booking, with the refusal in the reply and after it, also with `wait=False` | values set back; values stay; a refusal that comes after the reply is never `refused` | the order decides |
| a block over two radios, one stopped before the instant; one with only requests; an exception inside; more waiting starts than the event bound | §7; every start answered, no `RecordBoundWarning` | the exit does not wait; a false warning |
| a passed `at`: one tick before now, at now, on a receive clock, on one not yet looked up, on an unknown one, on receive Replay, on the output of a host radio's recorder and on one behind a component, for `rx.start` | §8 | right or `CaptureGap` by phase; 13 ms late |
| `connect; capture` with receiver noise; `connect` with transmit only or receive Replay | no zeros at the head; stands at T0 | 24 zeros |
| `radio.report_start` true, false, no Bool, beside the start mark and `samples` | answered; not; refused; answered | refused as unknown |

Each early return between asking and booking gets a mutation row: a forgotten answer is a call that waits for ever.

**Hardware tests affected:** none pins the new behaviour today. For the next bench: the real end of a `Stop` against the client's 11 ms (measured: 10.3 to 11.4 ms after the *submission*, `plan/phase7/bench-results.md:568-583`); the LO's lock time; a slow receive LO; the pairs in `bench_8c3.py`.

**Size.** The prototype adds, without tests, 128 lines to the Vocabulary, 107 to MockRadio, 187 to the UHD Module and 165 to `session.py`; it lacks the new name, the refusal of a cancelled switch, the report of an unconfirmed Stop and the schema. INFERRED for the whole step: 460 lines of Rust with 800 of tests, 175 of Python with 400, 180 of documents.

## 17. Not checked

- **No USRP.** The UHD results are from the fake device; the LO's lock time and all device times are declared or assumed values.
- **The client against the UHD Module.** The client ran on MockRadio and in simulated time, the Module's events on the fake. That 1 ms is enough on a loaded host is INFERRED.
- **The order of reply and event** of §9: read in the code, not provoked.
- **The box as it now stands:** no new reader has seen it.
- **Random orders and the streams lock.** The tests on the fake passed the lock's check, which proves nothing for other orders. A loss between a refused start's release of the lock and its refusal is answered too early by the prototype, which takes the start out only after the refusal (read).
- **The table rows marked as not built or read,** and what becomes of a receive stream whose restart the device refuses (`provider/rx.rs:684`): it stays on and is lost after 1 s, as today.
- **A live gain** beyond MockRadio; **the full test suites and the gate.** Only the tests that use these calls were run, by name.

## Changes

| Date | What |
|---|---|
| 2026-12-28 | Draft 3, after the re-check: the answer comes last on every path, and refusals name their Action (§4); the gap behind a burst counts in the end of `send` and `stop` (§4); the 1 s counts from the first result without a usable sample (§4); `start(samples=n)` adds no 1 ms (§3, §5); a passed `at` depends on where the samples come from (§8); a live gain is a key, and the flag bits are closed to it (§11); the box, the list open to veto (§2, §15) |
| 2026-12-28 | Accepted: the owner's three answers (§15) |
| 2026-12-29 | The text of §2, corrected while writing the README (run on MockRadio): a receive Replay capture does not read a recording that began before it (without `at`); `rx.start` without `at` takes 10 to 15 ms, by how long ago the stream stopped; a passed `at` is not an error where the samples can still come (§8) |
