# Review report — schemas outside the Kernel

**FAIL.** I found five major findings and four minor findings. The principal blockers are incorrect claims about receive starts, ambiguous Replay error reporting, and transmit warnings that assert more than the Provider knows.

`VERIFIED` below means established by static inspection of the resulting tree, including existing test scenarios. `INFERRED` identifies a failure sequence whose occurrence on hardware I have not established.

## Major findings

### 1. A missed bounded receive start can still say it started

**Failure scenario.** A timed `start_rx` asks for 15 ms, gets an origin of 25 ms, and has a two-sample bound. The device misses the start. Its `LateCommand` reaches the owner at 26 ms, when a restart would be past the bound. Nothing starts, yet the first `LATE_COMMAND` says `applied: 25 ms`. The second says no restart occurred.

**Major · VERIFIED**

- `crates/ezsdr-radio-uhd/src/provider/rx.rs:417–425,682,766–769`
- `crates/ezsdr-radio-uhd/src/provider/rx.rs:5572–5583`
- `design/07-radio-model.md:141,321`

`carry_result` calls `tell_late(begun, true)` before classifying the result. Once the clock reaches the origin, this consumes `stream.late` and emits `Some(origin)`. The later `tell_late(true, false)` cannot correct it.

The new test exercises the opposite ordering, with the clock still at 20 ms. The difference in the reported facts depends on when the owner observes the clock. A preceding timeout after the origin can produce the same problem.

There is also a contract conflict. RM-25 still specifies `applied: <origin>` for a delayed segment, whereas the new test expects both events to omit it when nothing started.

**Smallest fix.** Settle the distinction between an assigned origin and an actual start in RM-25 and RM-11. Under the brief's stated semantics, retain the pending late-start information until the outcome is known. Test the same missed bounded start before and after the origin, including an intervening timeout. Assert both complete payloads and their order.

### 2. Receive Replay can report an applied origin although it issued no command

**Failure scenario.** A delayed timed receive Replay segment reaches its command loop after its origin. Every port skips `rx_start_local`. The segment is already too short to reissue. The original late-start event nevertheless says the requested command was applied at the origin.

**Major · VERIFIED**

- `crates/ezsdr-radio-uhd/src/provider/replay/rx.rs:423–431,450–458,565–570,679–693,704–708`
- `python/ezsdr/session.py:285–289`

The command loop explicitly distinguishes ports whose start passed before issue. The subsequent `record` path emits `applied: Some(origin)` solely because the origin passed or the cut became due. The new `issued` flag only governs the second event emitted by `reread`.

Consequently Python can announce that reception started at an instant for which no port received a start command, followed by a warning that the restart did not happen.

**Smallest fix.** Carry the original issue outcome into `Seg` and use it when resolving the pending RM-25 event. Cover a timed, delayed segment with every original command skipped and no possible reissue. Also cover successful reissue and partial original issue, checking both events separately.

### 3. Replay accepts a pre-start error as proof of late radiation

**Failure scenario.** A Replay repeat is handed to the device ahead of its scheduled start. A `TimeError` arrives in a later drain with a tick between the issue call and the scheduled start. The owner ends the repeat and reports `late_radiated`, although that tick precedes the instant at which the repeat could have been late.

**Major · VERIFIED for the code path, INFERRED for hardware occurrence**

- `crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:1126–1128,1192–1203,1216–1218,1295–1306,1532–1542`
- `crates/ezsdr-radio-uhd/src/provider/replay/owner_tests.rs:2955–2970`
- `design/18-uhd-radio.md:638`

The correlation floor is the device time **before issue**. UR-28d specifies the first `TimeError` at or after the repeat's **start**. The new nonnegative filter suppresses the negative lateness value but still emits the affirmative `late_radiated` outcome and initiates settlement.

The stale-report test supplies a tick before the issue call. It misses the interval between issue and playback.

**Smallest fix.** For ticked Replay `TimeError` reports, check the applied playback start in both running and settling paths before attributing the report. Preserve the raw report. Add cases immediately before issue, between issue and playback, at playback, and after playback.

### 4. Replay conflates an already reported tickless error with no error

**Failure scenario.** A running repeat receives a tickless `TimeError` and emits `late_radiated` without `late_by_ns`. During settlement another port reports a ticked error for the same head. The owner emits `late_radiated` again. Conversely, a tickless error first read during settlement after a Stop is ignored.

**Major · VERIFIED for the state transitions, INFERRED for the report sequence on hardware**

- `crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:257–259,1216–1236,1401,1532–1543`
- `crates/ezsdr-radio-uhd/src/provider/replay/owner_tests.rs:3330–3342,4204`
- `design/18-uhd-radio.md:638–640`

`settle.late` serves two purposes. It stores the measurement and indicates whether the owner has already told the error. A tickless error leaves it `None`, even after emission. The settlement handler uses `late.is_none()` to decide whether to emit and requires a tick to enter that branch.

The new tickless test checks the events before `settle_all_owner`, so a subsequent duplicate escapes that assertion.

**Smallest fix.** Track whether the error was reported independently of its optional tick. Use the same attribution and once-only rule during settlement. Test tickless followed by ticked, ticked followed by tickless, and tickless first discovered after Stop. Assert the final event count after settlement.

### 5. `late_at_device` still promises a drop the Provider cannot prove

**Failure scenario.** Burst A plays successfully but its acknowledgement is lost. Burst B arrives late. B's report retires both pending correlations, and A receives a `late_at_device` event too. The revised schema says at least one channel transmitted nothing of A. A may have played on every channel.

**Major · VERIFIED**

- `crates/ezsdr-radio-uhd/src/provider/tx.rs:507–540,1888–1913`
- `crates/ezsdr-radio-uhd/src/provider/tx/tests/mt3.rs:108–123`
- `schemas/radio/time_error_payload.v1.json:69–71,121–133`
- `design/07-radio-model.md:149`
- `KNOWN_LIMITATIONS.md:213–216`
- `python/ezsdr/session.py:281–284`

The existing test explicitly demonstrates that a played burst can be named. KL-45 documents the limitation. The new schema annotation and RM-11 give a stronger guarantee than the correlation algorithm supports.

The `resumes_at` description also promises complete silence from the burst's start, despite the documented possibility that another channel transmitted it.

**Smallest fix.** Preserve UR-28's existing conservative correlation policy. Describe `late_at_device` as the Provider attributing a device lateness report to a pending burst, explicitly allowing lost acknowledgements and partial-channel playback. Describe `resumes_at` as the Provider's planned resume. Align the Python warning with the uncertainty.

## Minor findings

### 6. Python presents an assigned restart as an observed start

**Failure scenario.** The device accepts a timed restart at T1 but misses it again. The first warning says reception started at T1. No usable sample at T1 is necessary for that warning. Subsequent warnings for the same requested instant can be grouped under that first message.

**Minor · VERIFIED**

- `crates/ezsdr-radio-uhd/src/provider/rx.rs:766,775–790`
- `crates/ezsdr-radio-uhd/src/provider/core.rs:182–195`
- `python/ezsdr/session.py:285–289,313–317`
- `design/16-easy-api.md:234`
- `design/18-uhd-radio.md:415`

A successful restart command places the device in `Armed`. RM-44 reserves a receive `started` answer for evidence from a usable block. The Python text treats the weaker evidence as equivalent to that answer.

Grouping by requested instant also allows a later unsuccessful restart to be summarized by the earlier successful assignment.

**Smallest fix.** Say that the restart was scheduled for T1. Include the outcome and applied instant in the grouping key, or preserve the final outcome explicitly. Add a successful issue followed by another miss and a refused restart to the warning tests. Update EA-16f alongside the text.

### 7. Python recommends retransmission even when Replay reported radiation

**Failure scenario.** A Replay repeat starts late and radiates samples. Python tells the caller to ask further ahead and send it again. Following that advice can repeat a transmission that already occurred.

**Minor · VERIFIED**

- `python/ezsdr/session.py:279–284`
- `python/tests/test_telling.py:128–132`
- `design/16-easy-api.md:231`
- `schemas/radio/time_error_payload.v1.json:73–76`

The new tickless `late_radiated` test explicitly pins the generic resend advice. The outcome itself says samples went out. Missing `late_by_ns` changes the availability of a measurement, not that distinction.

**Smallest fix.** Give `late_radiated` its own warning stating that transmission occurred late and the repeat was stopped. Avoid unconditional resend advice. Test the warning with and without a measured lateness and update EA-16f.

### 8. The refused-restart test passes when the event disappears

**Failure scenario.** Remove the emission on a refused restart while preserving the refusal and preventing further restart attempts. The new assertion still succeeds.

**Minor · VERIFIED**

- `crates/ezsdr-radio-uhd/src/provider/starts_tests.rs:1154–1162,1178–1190`
- `plan/maintenance/tools/mutations.json`, row `VR-A14`

The assertion uses `.iter().all(...)`, which succeeds for an empty collection. The next check snapshots the event count after the first refusal and only verifies that it stays unchanged. `VR-A14` changes the payload of an existing event, so it does not cover disappearance.

**Smallest fix.** Assert exactly one initial event, its stream node, requested instant, absence of `applied`, and its position relative to the refusal. Assert the count again after the segment ends at its bound. Add a mutation that suppresses the refused-restart emission.

### 9. Existing documentation and a round-trip fixture retain the old payload meaning

**Failure scenario.** A caller follows KL-13 to locate a moved `send_asap` start in `resumes_at`, or an implementer follows the round-trip fixture and gives an unclosed burst a fabricated lateness.

**Minor · VERIFIED**

- `KNOWN_LIMITATIONS.md:159`
- `crates/ezsdr-radio/tests/radio_model.rs:731`
- `design/07-radio-model.md:149–151`

KL-13 still says a repeat's `send_asap` carries its new start in `resumes_at`. The fixture serializes `UnclosedBurst` with `late_by_ns: Some(7)`, despite the revised producer obligation that this cause has no lateness.

**Smallest fix.** Update KL-13 to name `starts_at`. Use `TimeErrorCause::Late` for the measured-lateness fixture and retain the separate unclosed-burst fixture with the field absent.

## Other reviewed areas

| Area | Static review result |
|---|---|
| Mock transmit and early Run refusal | The changed paths use `starts_at` for moved starts, omit lateness for an unclosed burst, and omit `applied` for an early refused Run. |
| UHD host restart locking | The normal restart emission occurs after the local receive-chain guard is dropped. I found no added lock hold across that emission. |
| Replay receive locking | The extracted reissue operation returns before emission, including its error return. I found no newly retained device lock around the event. |
| Stream attribution | The changed receive emissions use the owning receive index. I found no wrong-stream assignment in those paths. The refused-restart test should pin that property. |
| RF envelope | Both production readers use the object-shape check before deserialization. The root-list and nested-band-list cases are covered. |
| Server framing | The examined paths remove `read.size`, retain the frame byte count, reject a body on the first hello, omit empty optional response members, and accommodate absent members in Python. The open envelope is consistent with the stated decision. |
| Simulator | The changed channel and fault bounds agree with their readers. The provisional `sim.radios` exception is isolated in the schema-update check. I found no additional blocker in the reviewed simulator changes. |
| Sink | No sink schema or producer change appears in the supplied patch. |

## Verification limits

I reviewed `brief.md`, the supplied patch, the resulting source and schema files, relevant accepted rules, existing regression scenarios, and the associated mutation definitions. I made no edits, started no builds, and ran no tests, mutation jobs, or hardware operations.

I did not independently regenerate the schemas, execute a JSON Schema validator, establish the hardware frequency of the inferred Replay sequences, or exhaustively audit unchanged Kernel and sink implementations. The locking assessment is static and does not establish runtime timing under contention.

**Final verdict: FAIL.** Resolve the receive-start evidence and Replay reporting issues, and reconcile the published transmit guarantees with the existing correlation behavior before freezing these schemas.