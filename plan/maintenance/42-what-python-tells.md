# Python tells what did not go as asked: design

| Field | Value |
|---|---|
| Status | reviewed by Astra and Neon (draft 1, both FAIL), rewritten smaller 2026-12-28; the owner decided the rule on 2026-12-27 |
| Covers | table D rows D2, D3, D4, D5, D6/B4, D11, B8 and P2 of the blind prediction |
| Evidence | VERIFIED = read at file:line, or run on the Mock (demos d1 to d6, not kept). INFERRED = derived. Nothing was run on a USRP |

The owner's rule: asked and not done is an exception; done but not as asked is a warning; else silence.

## 1. Recommendation
1. **Each event is told once, as a warning, by the next call that waits.** The client keeps one integer, the index of the first event it has not read. It does not decide which capture an event spoiled: the warning gives the event's instants and the capture's own, and the reader compares.
2. **A timed `repeat` that cannot start on time is refused by the radio.** It carries a second value, `on_time`, of the mark `switch` already uses. Found late only at dispatch (UHD), it starts at the next period counted from `t`.
3. **A capture that starts later than its `at` raises `CaptureGap`**, judged by the client from the artifact.
4. **`run()` raises** for a failed Run and for refused scheduled work; the exception carries the result.
5. **Nothing is needed in the Kernel or the protocol**, not even for the schedule's ids (§5).

## 2. Telling
**The cursor.** Replies to `submit`, `wait_for`, `advance` and `status` carry the number of events so far (`protocol.rs:281, 288, 301, 323`), and an index names one event for the whole Run (KC-29a). When the last count is past the cursor, the client asks `events { from: cursor }` once and moves the cursor over all it received. An event at the cursor that the client's own wait returned also moves it by one, only when it is the awaited answer (B2), so a quiet capture sends no extra request (d1: its only new event is its own `CAPTURE_WRITTEN`).

| Call | Tells pending events | Its own warning |
|---|---|---|
| `capture`, `result`, `pieces`, `sleep`, `wait_until`, `wait_for` | yes, after its own work succeeded | `pieces(handle)`: a late start, told before it takes a capture in memory (B5) |
| `close` | the rest, from the Manifest's `events.delivered[cursor:]` | cleanup failures, an early end, bounds |
| `run`, `Session.run` | all of that Run's; `Session.run` leaves the parent's pending | coercions, cleanup failures, bounds |
| `connect`, `set` and assignment, `start`, `repeat`, `switch` | no | coercion, clipping |
| `request`, `stop`, `submit`, `events`, `read`, getters | no | none |

- **The call's own exception wins.** Nothing is told then; it stays pending for the next telling call.
- **A capture tells after its judgement and before its `read`.** If an error filter raises, the capture is still in memory: `sdr.pieces(w.artifact)` reads it.
- **`wait_for` tells before it marks its event as returned**, so after a promoted warning the next `wait_for` returns that event.
- **Pending warnings are queued and taken one by one.** An error filter stops at the first; the others stay for the next call.
- **`events()` neither tells nor moves the cursor; `wait_for` tells what came before the event it returns, which may be told again** (B5). The docstrings say so.
- **`close`** keeps the Manifest and closes the connection first, then warns. It warns nothing when a `with` block is left by an exception. Docstring: "what `close` could not tell is in the Manifest".
- **A Session is used by one thread**, as today; one sentence in its docstring.
- **What is not caught.** A body past the record bound (RS-34a) is told only by the count (B3). A report that arrives after the wait's reply is told by the next telling call. On a USRP that can be an underflow in a capture's last milliseconds (INFERRED). A pause that began before a capture and was already told is not told again. The Manifest has both.
- **A refusal after its call returned.** Only a call that waits for that action raises: `result`, `capture` and `pieces` for their request. Elsewhere it is a warning, because the running call did what it was asked. The client keeps the action ids it already raised for (its own `sink.cancel`'s ids and a request that raised `CaptureTimeout` among them, B2), so `Rejected` is not followed by a warning; an id is dropped when the cursor passes its event. A refused raw `submit` is warned about.
- **Alternatives rejected.** Marks in `CAPTURE_WRITTEN`: the Sink does not know events, and marks are made at the Manifest's assembly (KC-42). Events in the `waited` reply: saves about 0.24 ms in the rare case. A grace wait: slows every capture. Overlap intervals (draft 1): the payloads name no burst, so an interruption cannot be assigned or ended reliably.
- **Flood.** One warning per call, class, source, kind and cause, with the count and the first and last instants. Past `N` bodies of a row (KL-48) `EVENTS_OMITTED` gives one `RecordBoundWarning`; `close` gives the totals, as today.

## 3. What is told
`<s>` is the source, `<t>` seconds after the Session's start. With `n` > 1 a text gains `<n> times, last at <t> s`. Any warning a capture gives ends with `; this capture is <t0> s to <t1> s`.

| Event | Outcome and text |
|---|---|
| `TX_UNDERFLOW { starved }`, resumes | `TransmitWarning`: `<s> ran out of samples at <t> s and resumes at <t2> s: the host did not keep up. Lower the rate, or play the repeat from the device with "tx_replay": true; see KL-5` |
| `TX_UNDERFLOW`, does not resume | `TransmitWarning`: `transmission on <s> ended at <t> s (<cause>): start it again with repeat()` |
| `TIME_ERROR { send_asap }` | `TransmitWarning`: `<s> was asked to start at <t> s and starts at <t2> s [or: <late_by> late]: ask further ahead` |
| `TIME_ERROR { late_at_device }` or `TX_UNDERFLOW { lost }`, resumes | `TransmitWarning`: `<s> sent nothing, or not all, from <t> s to <t2> s: the device got the samples late or lost some` |
| `TIME_ERROR`, other outcomes | `TransmitWarning`: `a burst on <s> for <t> s was not sent as asked (<cause>, <outcome>): ask further ahead and send it again` |
| `COMMAND_REJECTED`, `REQUEST_REJECTED` not raised for | `EzsdrWarning`: `<kind> on <s> was refused after its call returned: <reason>. It did not take effect; ask again` |
| `EVENTS_OMITTED`, from a Session's events only: told from a Manifest, the totals tell it once (B1) | `RecordBoundWarning`: `more than <N> <kind> of <s>: later ones are only counted. Raise delivered_per_source_kind; see KL-48` |
| any other event of severity `warning` or `error` | `EzsdrWarning`: `<kind> from <s> at <t> s: <payload>. See the event tables of the specifications for what to do` |
| `CAPTURE_WRITTEN`, `RX_OVERFLOW`, `START_LEAD_SHORT` (the start kept its instant, RM-10), `TIME_ERROR { refused }`, `info`, `debug`, a `fatal` event that ended the Run | silence: lost samples in a capture raise `CaptureGap`; a refusal has its own event; the end is told as the end |
| a `fatal` event after which the Run went on (B3) | as any other `warning` or `error` event |

| Value or field | Outcome |
|---|---|
| a coerced value | `CoercionWarning`: `gain of tx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)`; silent when the Spec's `policies.coercion` accepts the key |
| a component of `x` outside [−1, 1] in `repeat`, `switch`, `waveform` | `TransmitWarning` before anything is sent: `<k> of <n> samples are beyond full scale 1 (largest <p>) and will be clipped: scale x` |
| `at` between two samples | silence: the next sample, documented |
| `cleanup_failures` | `EzsdrWarning`: `cleanup failed at <step> of <fragment>: <reason>. Check the device before the next Run` |
| the Session had ended before `close()` | `EzsdrWarning`: `the Session had ended before close(): <reason>`, unless a call already raised `RunEnded` |

**Values, and an error filter:**
- `start` and `repeat` collect the coercions, warn after the last key is in the set-back list and before the action is sent. Promoted, the warning sets the values back and nothing starts (`_submit_after`, `session.py:631`).
- A coercion warning given before a refused action is accepted: the values were judged, then set back (B5). `connect`'s text has no reason: `connected` carries none (B5).
- A single `set` or assignment warns after the value took effect; promoted, the value stands.
- `connect` compares what it was given with `connected.effective` by SB-6a's `math.isclose` and closes the server if the warning is promoted.
- Component waveforms are not checked. A count in the UHD Module would sit in the decode before the lead is judged (`control.rs`: `share.get` runs before `receipt` is read), so it is not proposed.

## 4. The late rule
### 4.1 `repeat(at=t)`
`Tx.repeat` sends `radio.repeat_operation = "on_time"` when the call or `aligned` gives an instant. The mark is valid only as the sole metadata of a timed repeat under `send_asap_and_flag`; anything else is refused by the check that exists. Other bursts keep their policy.

| | Change |
|---|---|
| Receipt, Mock (`lib.rs:2766-2830`) and UHD (`control.rs:752-830`, host-fed and Replay) | outcome `SendAsap`, or `region_move` returning another sample than asked: `COMMAND_REJECTED` with the action's id and no `TIME_ERROR`. Nothing is booked. The decision instant, lead and Replay floor stay as they are |
| Dispatch, UHD host-fed (`tx.rs:1453`) | the start is `repeat_boundary(held.k, period, bound)` instead of `bound`. A start past the window goes back to the held list, as today, so `stop()` cancels it |
| Dispatch, UHD Replay (`replay/tx.rs:864`) | the same function on `floor.k`. If the new issue edge is later than now, the booking stays `Held`, not claimed, not issued, until that edge |

- **The refusal's text**, from one function in `ezsdr-radio`: `RM-14: the repeat cannot start at its instant: the radio is <d> ms too late for it; give a later at, or none to start as soon as possible`. `repeat` raises `Rejected` and sets its values back.
- **A second move keeps the lattice**: `held.k` is already on it, so its next boundary is too.
- **The numbers of a moved start** (every move at dispatch, also a Replay move that stays `Held`): `repeat_boundary`, `try_instant` of the new start and of its issue edge are checked for overflow, and the burst is dropped as today when they fail; `late_by` is the new start's instant minus the original target, at the first move and at each later one; the record (`closing::Slot::moved`, `held.open.late`) and `TIME_ERROR { send_asap, target, resumes_at, late_by_ns }` say the same numbers. Tested on the `issue` row and the `BurstRecord` after a held move and after two moves.
- **The event:** each move emits `TIME_ERROR { late, send_asap, target: t, resumes_at: the new start, late_by_ns: new start − t }`. Today's helper is silent after the first move (`tx.rs:1351`) and gives the shortfall instead; for marked bursts both change.
- **The lattice** counts from the sample admission gave `t` (rounded up, SC-23a), which may be on another related clock. An unrelated clock is `Rejected`, as today.
- **The action log** keeps `admitted` with the asked `at`; the event is the radio's answer.
- **UHD cannot promise:** an answer in the call for lateness found later; a short silence when the period is long; a held phase on Replay once the start was issued (`late_radiated` stops the ports). **The Mock** is stepped and is never late after receipt.
- **`aligned` does not roll back:** if the second radio refuses, the first stays booked. The docstring says so and names `stop()`.
### 4.2 `capture(at=t)`
- Exact `Fraction`s: an `at` on a SampleClock goes through its origin and ratio unrounded. An unknown clock refreshes `status` once; an unrelated one is refused by the recorder (d3).
- `first` is the first **stored** sample: the first run `_runs` gives, so a leading gap counts.
- The capture's clock has origin `O` and ratio `r = num/den`. The asked sample is `k = ceil((t − O) / r)`.
- If `t` is before `O`, the clock began after `t`. A radio's clock begins on a multiple of `num` (RM-25; the first segment at T0, before which none can begin), so when `O − t < num` and no earlier clock of the stream had a sample at or after `t`, the asked sample is 0, whoever started the stream; otherwise the capture is late by `first − k`: a late start makes the capture at its instant late. A component's output begins at its input's origin, on no lattice of its own, and has no such allowance.
- `first > k` is late: `CaptureGap`, `EA-17: <id> starts <d> ms after the asked instant: ask further ahead, or after the earlier requests; sdr.pieces(e.artifact) returns what it holds`. A gap or a partial capture adds its reason. An artifact with no stored sample keeps today's reason only.
- `pieces(handle)` returns the pieces and warns instead.
- A capture at an instant before the first segment of a fresh Session is judged by the same rule: it is late unless T0 is within `num` of it. The milliseconds are of the capture's own root (`ratio · nominal_rate`).
### 4.3 A repeat that ends for good (D11)
It was done, then stopped: a warning, once. Three places in `tx.rs` end a burst with only a note and get an event:
- **A short send** (`Tx::short_send`), of the burst or of the held sample before it (`Tx::send`): `COMMAND_REJECTED` with the burst's id when nothing of it was accepted yet, otherwise `TX_UNDERFLOW { lost }` without `resumes_at`. A switch that took nothing, and a continuation whose held-sample send took nothing, give both: the refusal and the burst before's `TX_UNDERFLOW { lost }`.
- **The timeline expired** (`Tx::timeline_expired`) and the burst does not resume, a held sample alone included: `TX_UNDERFLOW { starved }` without `resumes_at`, at once (a streamer reopened before the device's report is read would lose the report). A repeat paused there is told by the report, unless its close needs that reopen: then at once, with `resumes_at`.
- **One end, one event:** both go through one function, which marks the report of the device burst open then, and that one only; a report is silent when every device burst it retires is marked. A Stop, halt or loss queued by then tells the end instead.
- **A send that raises** already emits `COMMAND_REJECTED` with the device's message and no id; it stays, and is told as a refusal. A resume point or a switch's boundary that does not fit the clock also emits `TX_UNDERFLOW` without `resumes_at` beside its note, because the pause was told as one that resumes (B3).

### After the code reviews (2026-12-28)
- A late timed `rx.start(at=...)` is not warned of by the client, which cannot tell which start a segment belongs to; the radio, which plans the segments, tells it (section 12).
- Clipping is RM-13's rule. A queued warning takes the artifact and span of the call that gives it. `run()`'s instants count from `armed`.
- `LINK_BACKPRESSURE` is always told, also where a capture's gap tells the loss: it comes only from a `block` link, chosen to be told at once. Silent besides the table: a component's Action refused because the Run was ending, a request the user cancelled.

## 5. `run()`
- **Order:** build the `RunResult`; find the failure; give all warnings; then raise. A failure wins over a promoted warning; otherwise the first promoted warning is raised. Each carries `.result`.
- **Failure:** `RunEnded` when the Run `failed`, aborted, or was stopped by a policy, unless the Spec's own `policies.failure` maps that event to `stop`. Else `Rejected` when scheduled work was refused: `<n> scheduled operation(s) were refused: <reason>; …`. A `duration` that ends the Run is silent.
- **Whose refusal?** The schedule's ids are fixed by order. The counter starts at 1 (`pipeline.rs:169`), the timed entries take their ids as one block at arm (`pipeline.rs:941`), and no Module's action is admitted before `Running` (KC-24a). So in a Run that reached `Running`, with `m` timed entries of the Manifest's Spec (B4), actions 1 to `m` are the schedule's, in `(instant, index)` order. Run: of three bursts listed out of time order beside a `stop`, the two refused were actions 2 and 3 (d5). No Manifest member is needed. KC-17 states this in one sentence, and one Kernel test with a component pins it.
- **Limits:** a refused scheduled `stop` has a later id and is a warning. A burst dropped by the late policy the Spec chose is a warning. A scheduled capture that starts late is not told; its continuity shows it.
- **The server:** `ezsdr.run` closes it before raising when the Run wrote no artifact. Otherwise it lives until `e.result.close()` or collection, as for a returned result.
- **A child Run** caught outside the parent's `with`: `e.result.manifest`, `path` and `termination` stay readable. Its captures are files the closed Session no longer serves; read them inside the block. No machinery.

## 6. Names
```python
class EzsdrWarning(UserWarning): ...            # .artifact: the unread capture, or None; .result: the RunResult, or None
class CoercionWarning(EzsdrWarning): ...
class TransmitWarning(EzsdrWarning): ...
class RecordBoundWarning(EzsdrWarning): ...     # exists; its base changes
```
- `warnings.filterwarnings("always", category=EzsdrWarning, append=True)` at import: shown every time, and any filter of the user wins (run: shown 3 of 3; raised under `-W error`; silent under `ignore`).
- The warning points at the first frame outside the package.
- Exceptions: `Rejected` and `RunEnded` gain `.result`, `None` except from `run`. `CaptureGap` serves the late capture.

## 7. Before the freeze
- **Kernel and protocol:** nothing. KC-17's sentence describes what the code does.
- **Limitations touched:** KL-5, KL-13, KL-22 (now an error), KL-48.
- **Radio Vocabulary:** the mark's value (RM-13), its rule (RM-14, RM-16, RM-40), and `resumes_at` on `send_asap` (RM-11, RM-22). No schema changes shape.
- **Python:** the new exceptions, since they stop scripts that run today.
- **Rejected for the late rule:** a fourth `LatePolicy` (a frozen Kernel enum, meaningless for a finite burst); changing `send_asap` for all (components chose it); the client comparing `at` with `now` (it does not know the radio's lead).

## 8. Six programs
| Program | Outcome |
|---|---|
| `sdr.rx_channels[0].gain = 7.77` | `CoercionWarning: … asked 7.77, got 8.0`; the getter reads 8.0 |
| `t = sdr.after(0.001); slow(); sdr.tx.repeat(x, at=t)` on a USRP | `Rejected`; nothing sent, values set back |
| `r1 = rx.request(2000); r2 = rx.request(1000, at=sdr.after(0.0005)); rx.result(r1); rx.result(r2)` | the second `result` raises `CaptureGap`; `sdr.pieces(e.artifact)` gives the samples |
| `tx.repeat(x)` too fast for the host, then `y = rx.capture(n)` | `y`, with one `TransmitWarning`: the count, the instants, the capture's span, `tx_replay` |
| `ezsdr.run(spec)` with two overlapping scheduled repeats | `Rejected`; `e.result` holds the Run. Today it returns quietly (d4) |
| `tx.repeat(3 * x)`, `abs(x)` near 1 | `TransmitWarning`, then the clipped repeat |

## 9. Two landings
**1. The late rule**
- *Mark and receipt*, Mock and UHD fake, host-fed and Replay: the mark alone, with another key, on a finite burst, untimed, under another policy; on time, one sample late, in the Stop region with and without a displacement, after an aligned sibling.
- *Dispatch:* late by under one period, one, several; twice in a row; a Stop between the old and the new Replay issue edge cancels it; a halt that wins. A first send of 0 and of some samples; a later short one; an expired timeline.
- *Capture:* late; behind another; `start` at the same `t`, whole and fractional ratio; a leading gap; no stored sample; `at` from a `Piece.start`.

**2. The telling**
- *Cursor:* a quiet capture sends today's requests; an event is told once, by the next waiting call, never by `repeat`; `wait_for` on a later event does not lose an earlier one; 1 000 underflows in one call are one warning; a late refusal warns and is not repeated after `Rejected`.
- *Precedence and filter:* a pending event survives a `CaptureTimeout` and a `CaptureGap`; `close` tells the rest, and nothing with an exception in flight; `capture` then `pieces(w.artifact)`; a coerced `repeat` sends nothing; two pending warnings come from two calls; `wait_for` still returns its event.
- *`run`:* a refused burst with a component's refused burst beside it; a failed Run; an asked policy stop; a promoted warning; `e.result` closes the server.

| Size, lines (INFERRED) | Rust | Python | Tests | Specs, docs |
|---|---|---|---|---|
| 1. late rule | 110 | 45 | 350 | 60 |
| 2. telling | 0 | 170 | 300 | 60 |

## 10. For the owner: no question left, four things to be told
1. A refusal that arrives after its call returned is a **warning**, not an exception, unless the call waits for that action. This narrows the rule.
2. `run()` raises for a failed Run; EA-16 says today that it does not.
3. A capture does not say "samples were lost in me". It gives both instants, and a pause already told is not told again.
4. Not told: clipping of a component's burst, and a scheduled capture that starts late in `run()`. A refused scheduled `stop` is only a warning (B4).

## 11. The findings
| Finding | Taken? |
|---|---|
| Astra 1, Neon 1: one cursor cannot also mean "acknowledged" | yes: it moves only over what the client read; fetched events may be told again. No index set, no `events` count in `connected` and `ran`: the next reply has it |
| Astra 2: threads, observation point | yes: one sentence each; no lock |
| Astra 3, 4, 5, Neon 2: intervals start wrong, have no owner, are evicted | yes: no intervals and no history |
| Astra 6, Neon 3: late refusals without an id, or a component's | yes: a warning, never `Rejected`, so nothing is attributed. No id is added to the Provider's paths |
| Astra 7: precedence and recovery | yes (§2). Not attaching secondary failures to an exception: the Manifest has them |
| Astra 8: `run` loses the result | yes. Not reading a child's captures after the parent closed: machinery for a rare case |
| Astra 9, Neon 8: schedule ids need a Manifest member | the need yes, the member no: the ids are 1 to `m` (§5). Draft 1's "optional member later" was wrong and is gone |
| Astra 10, Neon 4: a moved Replay start is issued early; second move; `late_by`, `resumes_at` | yes. Not a refusal when that move itself fails: the existing drop event is told |
| Astra 11: mark validation, Stop region, clip count before the lead | yes; the count is dropped |
| Astra 12, Neon 5: origin lattice, leading gap, exact fractions | yes; the client's own clock refusal is dropped |
| Astra 13: first and later short sends, expired timeline | yes. Not the uncertain switch: the event that caused it is told |
| Astra 14: a promoted warning hides an operation | yes: calls that send do not tell; coercions warn before sending |
| Astra 15: clipping by the literal range | yes |
| Astra 16: messages claim too much | yes: fewer texts, a cause named, one generic text |
| Astra 17, Neon 9: cut bookkeeping | yes: 64 captures, sums, status counts, component clipping, `.events` |
| Neon 6: `run` leaks servers, counts `undelivered`, silences `abort` | yes; the server is closed early only when there is no artifact |
| Neon 7: `accept`, double clipping, texts without advice, dropped bursts | yes; dropped bursts warn, since their policy asked for it |
| Neon 10: `aligned`, late `pieces(handle)` | yes: docstring; warning |

## 12. The radio tells a late receive start (2026-12-28)

`radio.LATE_COMMAND { requested: <asked>, applied: <origin> }` when a segment a timed `start_rx` began has its origin later than the first lattice instant at or after the asked one (RM-25; `timeline::late_start`), once, when the origin is reached; EA-16f words it. No new kind, member or type. A late start followed by a capture at the same instant is told twice (`CaptureGap`, then the warning): left, KL-72.
