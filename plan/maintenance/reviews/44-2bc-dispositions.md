# Note 44, sub-steps 2b and 2c: what to do with the reviews (orchestrator, 2026-12-28)

Opus: FAIL, 3 majors, 7 minors. Neon: FAIL, 7 majors, 4 minors. Nothing in 2b. No double answer and no wrong order was found.

| # | Finding | Decision |
|---|---|---|
| 1 | Opus M1, Neon 1: a receive start whose first samples a fault loses, cut inside that gap, is never answered | Fix in `rx_settle` where the cut is settled: `not_started`. Both faults in `rm_44_a_stop_before_the_first_sample`, one row |
| 2 | Opus M2, Neon 2: `started` at the opening, though a `Stop`, a `Provider::stop` or a switch at that instant sends nothing | Fix, not an exemption. `open_held` remembers the Action; it is answered at the first root tick after its first sample (`time::v_after(start)`), or when a `Stop`'s in-flight window sends its samples now. A burst closed before that ends `not_started`. One wakeup more, only for a start that asked. `at` stays the first sample's instant, and the event is never earlier than its `at`. The plan's section 2 line on `open_held` is changed by this |
| 3 | Neon 3: a loss that first falls due inside `Provider::stop` answers `uncertain` without a `DEVICE_LOST` and leaves a wakeup | Fix: while stopping, a loss takes no starts and schedules nothing; `stop_at` answers `not_started` |
| 4 | Opus M3, Neon 5: the lane reads its expectation from the answers and the refusals | Fix: both exemptions go. The lane predicts refusals from the script (stream state, instants) at least for: a burst on an idle stream and a `start_rx` on a stream that is off are taken; a start after the loss is refused; a second repeat, or a start on a running line, is refused. Add `x3xx`, and `rx_overflow` and `rx_sequence_error`, to the lane. The roll-back on `x3xx` comes from the script's instants, never from the answer |
| 5 | Neon 4, Opus M3: the judge lacks J4, `at`, and mixes a failed hand-over with a loss | Fix: `Facts` tells loss, failed hand-over and "a Stop reached it or its own policy dropped it" apart; `at` is present exactly for `started` and, when there is something to receive, `planned`; `refused` needs a refusal or a policy drop; `DEVICE_LOST` first only for a loss |
| 6 | Opus m1, Neon 6: row N44-2c-17 is equivalent | Delete the row; the refusal of a bad question goes through `reject_action_at` |
| 7 | Neon 7: MR-16 says a bad question is answered | Correct the sentence |
| 8 | Opus m2, Neon m3: `answer_lost_starts` in `Provider::stop` untested | The default Policy as a further case, and a row |
| 9 | Opus m3: one failed emission drops the other answers | Send all, return the first error after the drain |
| 10 | Opus m4, Neon m4: MR-17, MR-20, MR-25, MR-29, MR-37, RM-11 texts | Correct each to the code |
| 11 | Opus m5: the Mock never passes `ClockEnded` | Keep the branch (the shared `CancelReason` has it), delete MR-25's claim that it happens |
| 12 | Opus m6, m7: a no-op edit; the same two lines six times | Revert unless 1 needs it; one helper |
| 13 | Neon m1: J6 | `AskedStarts::is_empty`, in `MockRadio::retained()`, asserted at each script's end |
| 14 | Neon m2: the answer is stamped `time.now`, the refusal with the step's instant | Stamp both alike |
| 15 | Orchestrator: a stage that fails | Show with a test or by reading that the Run always ends after it; if a Policy can go on, a booked receive start is answered when the stage fails (`uncertain`) |

Row 2, one clause withdrawn: on `x3xx` a `Stop`'s in-flight window hands over a burst whose first sample is still ahead, so its `started` comes before its `at`. That is right: the device has the samples. Row 15: by KC-30 a failed stage always ends the Run, so nothing waits.

## Second round (Neon, 2026-12-28): FAIL, 2 majors, 7 minors

Major 1: a switch that replaces a repeat still held drops it in `read_tx`, and its start is never answered. This is the second round in a row with a start that leaves the Mock at a place where nobody thought of the answer (first `rx_settle`, now `read_tx`). So no further place is patched (AGENTS.md, 2-FAIL cap). The duty is taken away from the places:

**The rule.** `not_started` is no longer said where a booking ends. At the end of every `step` and of `stop`, whatever they return, MockRadio looks at each start that is booked and not answered, and ends the one that has no holder any more. The holders are the transmit books (unread, held, open and not begun) and the receive plans (a segment, planned or running, that has published nothing and can still publish). Refusals of that step have been sent by then, so they come first. A loss takes its starts before, as now. `refused`, `started`, `planned` and `uncertain` stay where they are.

- It replaces the answering calls in `read_tx` / `record_cancelled_burst`, `open_held`, `end_dropped_rx_starts`, `rx_settle` and the receive drain of `stop_at`. `asking` may go if the plan's `by` serves.
- It costs nothing when nobody asks (`AskedStarts` is empty), and adds no wakeup.
- `AskedStarts` gives the booked ones; the holders come from the state that transmits and receives, never from a second list kept for the answers.
- Tests: Neon's sequence (a switch that replaces a held repeat, timed and untimed in one step), and all of today's. One mutation row for each kind of holder left out of the sweep, and one for the sweep itself. Rows for the removed calls go.
- UHD (3a to 3c) uses the same idea where a stream's owner ends its turn: decided with its brief.

The rest: Major 2 (the judge takes a `Stop` for a policy drop): accepted, `Facts.dropped`. Minors 1 (a stale `opening`: set it without condition), 2 (falls away with the sweep), 4, 5 (a refusal and `started` for one Action fail the judge), 6: accepted. The lane: a rolled-back burst's `at` is the instant asked for; `stopped` holds only for a `Stop` not later than the first sample, where the script knows it. Minor 3: only `step_at` reset in `cleanup`. Minor 7: no; the Run has ended, and RM-44 promises an answer while it lives.

## Third round (Neon, 2026-12-28): the sweep FAIL (1 major, 6 minors), 2d PASS (3 minors)

- A major 1 (after a stage failed, a planned receive start that never began stays in the plan, so an orderly `stop` never answers it): accepted. After `user_code_failed` no receive segment begins or publishes, so the sweep takes none as a holder. Test and row.
- A1 (`asking` kept after a loss) and A4 (a stale `opening` wakes the Mock): accepted, both by one fact and not at the exits: an entry counts only while `AskedStarts` still has its Action. The sweep prunes `asking` by it before its early return; the wakeup and the `Begun` candidate look at it.
- A2 (`step` that panics is not swept): no. The Run ends (KC-30) and `stop` sweeps. A3 (`stop` sweeps after any panic): kept on purpose; it does nothing when nobody asked, and the panic goes on.
- A5 (no row for `segment.origin >= from`): accepted, with the test that needs it.
- A6 (judge and lane): accepted. The judge: `uncertain` by a loss has no refusal; a dropped start has a `TIME_ERROR` before its answer. The lane: a loss counts only up to the first sample, a repeat replaced by a switch is known, `taken` comes from the script wherever it knows the instant and that the start was not refused.
- B1 (a bullet of RM-13 still says the old rule), B2 (a row for the Action in the dispatch refusal, and the region is free after it): accepted. B3 (test name): left.

## Fourth round (Neon, 2026-12-28): MockRadio, the specs and UHD clean; the lane FAIL (3 majors), 3 minors

All three majors are the random lane's own model of a transmit burst; tests only, so this is the last fix, by the reviewer's scenarios.

- Majors 1 and 2 (a repeat is taken for replaced when a later switch did not replace it, or was replaced and then also counted as stopped or lost): accepted, but the lane gets no second model of the switch boundary. A repeat with an accepted switch submitted no later than its first sample is one the script cannot tell: its `bursts` row decides. A finite burst is never replaced. The directed tests hold the switch.
- Major 3 (a burst that vanishes passes): accepted. `started` needs its `bursts` row unless it was rolled back, with `at` the instant known; an untimed burst on an idle stream has a known first sample too.
- Minor 1 (any earlier `TIME_ERROR` passes): accepted, count those that tell a drop. Minors 2 and 3 (a comment, an entry nobody asked for): accepted.

## Last check (Neon, 2026-12-28): PASS, 7 minors

Four points of the lane's transmit model fixed (2,500 seeds for each rig pass on them), and one directed case added: a repeat whose switch is booked at its first sample plays up to it. The other two (a second joined burst that never opens; a finite receive segment that is planned and never published) belong to the delivery tests of `mock_radio.rs`, which hold them. 2c and 2d are closed.
