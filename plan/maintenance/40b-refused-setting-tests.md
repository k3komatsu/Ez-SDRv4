# A refused setting leaves the configuration (A11): test plan

The design is [40-refused-setting.md](40-refused-setting.md); its paths and marks (V, I) are used here. Revised 2026-12-27 after the reviews by Astra and Neon; nothing has been run.

No test takes its verdict from wall time; a wait has a bound only to fail. `eff(k)` is `RunHandle::effective()` for key `k`, `v0` the value from `prepare`. A renamed test that a spec cites is renamed there too (`rules.py` checks it).

## 1. Kernel

C: unit tests in `K/coordinator/configuration.rs`. K: `crates/ezsdr-kernel/tests/coordinator.rs` or `device_paced.rs`, except K7, a unit test beside `ActionView`.

| # | Sequence → expected | Test | Assertion and how it observes | Failure it catches |
|---|---|---|---|---|
| C1 | random sequences (§2) → as the model | `kc_27_the_configuration_follows_a_reference_model` | after every operation `shown()` equals the model's map; seed and operations are printed on failure | any error in fold, order, removal |
| C2 | directed cases, `shown()` after each operation. (a) U1, U2 of one key both pending, distinct values → U2. (b) then U1 refused → U2; U2 refused → U1; both → `v0`. (c) keys X and Y pending, X refused → X `v0`, Y stays. (d) U1 finished, no dispatch since, U1 refused → U1 stays. (e) U1 refused twice → as once | `kc_27_the_boundary_cases_of_the_configuration` | `shown()` | oldest wins; removal by key; removal before the fold |
| C3 | A, B of one key pending; the finished count reads 0 the first time and 2 every later time → B | `kc_27_a_fold_reads_the_finished_count_once` | the count is a closure that advances at each call; `shown()` is B, and the closure ran once | M1: A left pending over a folded B |
| K1 | set, refused in the step → `v0` | `kc_27_a_refused_update_leaves_the_configuration` | `eff` after `submit`; the double refuses by value | no restore |
| K2 | a key with no earlier value, refused → key absent | `kc_27_a_refused_first_value_leaves_no_key` | `eff` lacks the key | a default or empty value left |
| K3 | a schedule books U1 and U2 of one key and one of another key at T0, one batch; U1, U2, both or none refused → U2, U1, `v0`, U2, the other key always its new value | `kc_27_two_updates_in_flight` | `eff` after the first round. The state with both pending is C2's: here both have been handled | the wiring of ids and queue positions |
| K4 | the Provider holds its update unfinished (a gate in the double); the Sink refuses that id → value still shown; then the Provider takes it → the same | `kc_27_a_refusal_by_another_instance_changes_nothing` | `eff` before the gate opens and after. The Sink's event **is** delivered with that id: F3 protects the configuration, not the event | no emitter check; without the gate the test would pass on "finished" |
| K5 | a registered joint check ties X and Y. (a) X refused, then a Y legal only with X's old value → admitted. (b) X **taken**, nothing dispatched since, then a Y illegal with X's new value → rejected | `kc_27_a_later_check_judges_the_value_shown` | the entry's outcome; the whole configuration `coerce` was offered, recorded by the double | a refused value still judged; the Session's copy made from `settled` |
| K6 | dispatch of an update → at the point between `push` and the record the configuration lock is held | `kc_25_a_refusal_cannot_precede_its_record` | a `testing` hook, `on_update_pushed(Fn(bool))`, is called there with `configuration.is_held()`; the test records it and asserts `[true]` for one update. The hook is copied out before the lock is taken and only records: it does not wait, so a right build cannot deadlock | the lock not held across `push` |
| K7 | `ActionView` over a recording inner sink. (a) the inner `emit_refusal` reads the configuration before it returns → `v0` already. (b) the inner sink returns an error → the error is returned, still `v0`. (c) over a real `SinkView` with a source outside the root → `EventSourceOutsideRoot`, `v0`, no event | `kc_27_the_value_is_restored_before_the_event_is_sent` | the value the inner sink read; the result; the configuration afterwards | forwarding first; restoring only on success |
| K8 | a Module's update refused with the event bound at its limit → `v0`, event omitted | `kc_27_a_refusal_whose_event_is_cut_still_restores` | `eff`; the notice row's count | restore tied to delivery |
| K9 | refusals in an orderly, an aborted and a paced Run | the KC-24a sweeps, each with one refused update added | the sweep's own assertion; the field scan with `Arc<Locked<` | supplied code under the lock; a raw lock |
| K10 | device-paced. A Module dispatches gain G; the Provider takes it and holds. A Session sets frequency F, legal with the old gain only → **rejected** (the Ceiling). The Provider then refuses G. The same F again → admitted | `kc_27_a_session_value_is_judged_with_an_update_in_flight` | outcomes; the gain `coerce` and the check were offered: G, then the old one. The hold ends when the first outcome is in, and the second call waits for the refusal's event. A rejected entry dispatches nothing, so the first call does not wait for the held Provider | a copy from `settled`; the Ceiling's text wrong |
| K11 | (a) abort with U1 in hand and U2 queued: U2's id in `undelivered` and shown; U1 refused inside `stop` → restored. (b) a child Run refuses an update whose ActionId equals one pending in the parent → parent unchanged. (c) a Module's update never finished → still shown, Run ends normally. (d) `recv()` again without an answer → counts as taken | one assertion added to an existing test of each: abort, child Run, held Provider, `kc_25_an_admitted_update_changes_the_configuration` | `eff` | a freeze that drops or folds pending entries; state shared between Runs; an invented refusal |

A Session call to a Provider that never calls `recv()` again is KC-21a's budget failure, which has its tests; nothing changes there.

A component's submission is judged through another copy of the map (`admission.rs:42`): K5 (b) is repeated with the second value sent by a Module.

## 2. The configuration model (C1)

Independent on purpose: no settled value, no folding, no count. One history record per dispatched Action `{ id, inst, fragment, key, value, refused }`, and per instance the list of ids queued and the one in hand. `recv` finishes the one in hand and takes the next, if any. A refusal sets `refused` only if the emitter is `inst` and the Action is still queued or in hand. The value shown is that of the last record of (fragment, key) not refused, else `v0`.

Operations: dispatch an update; dispatch another Action (it takes a queue position and no value); `recv`, also on an empty queue; refuse the one in hand; and, as adversarial input no honest Module can give, refuse a queued one, a finished one, one of another instance, an unknown id, the same one twice.

Two instances with one fragment each and one with two fragments, three keys, about 2,000 sequences of 40 operations, from the splitmix64 generator style of `R/staging/index/tests.rs:32`. The test counts each kind of refusal and the states with two updates of one key in flight, and asserts that none is zero.

## 3. Radios and Sink

| # | Sequence → expected | Test | Assertion and how it observes | Failure it catches |
|---|---|---|---|---|
| M1, U1 | a named refusal at receipt | the existing `mr_28_a_refusal_naming_its_action_is_an_answer` and `ur_30_a_refusal_naming_its_action_is_an_answer`, renamed `…_is_a_refusal` | the recording sink got `emit_refusal` with the id, not `emit_answer` | a refusal on the old route |
| M2 | Mock: an update and a `Stop` in the losing step; and in a later step | `mr_20_a_stop_received_in_the_losing_step_does_not_cancel_the_loss` and `mr_20_an_action_after_the_losing_step_is_refused` | the `rejected` rows as today. The assert "no event" in **both** becomes: exactly one, a refusal naming the update | a silent drop; an event for the `Stop` |
| M3 | Mock: a failed stage, then an update | `mr_44_an_update_after_a_failed_stage_is_refused` | on `MockRadio::step` directly, as no Run gets there (I): row and refusal with `STAGE_FAILED` | the second drain left silent |
| U2 | UHD: published loss, then an update and a `start_rx` reach the loop | `ur_29_an_update_taken_after_a_loss_is_refused`, beside `ur_26_a_start_taken_after_a_loss_is_dropped_by_the_loop` (unchanged) | one refusal, for the update; no new device call | the drop at `control.rs:400` |
| U3 | UHD: the loss is published after the loop's check and before `book` takes the lock | `ur_29_an_update_that_crosses_the_loss_is_not_staged` | the test publishes the loss and then calls `book(update)` itself, which is that order without a race. The staged values are unchanged; one refusal; `assert_line_free` in the route shows the guard was dropped | a value taken on a dead device |
| S1 | capture Sink: a malformed request; a written capture; a waiting request ended by a `Stop`, by `sink.cancel`, by a start time that cannot be converted | `hd_14_a_requests_refusal_is_an_answer`, extended and renamed `…_is_a_refusal` | the recorded route: refusal, answer, refusal three times. In a Run, `eff` of the request key after the late ones is their own value | `S:577` moved by mistake; a late refusal that restores |
| S2 | a malformed request while `time.now()` fails | `hd_14_a_refusal_is_reported_without_a_clock` | one refusal, stamped with the step's `until` | M2 of the review: no event and no restore |
| X1 | directed, one table on the Mock and on UHD with the FakeDevice: receive set while streaming; while stopped; while a finite segment runs; transmit set while a burst is ahead; when idle; a value with an instant; a gain off the grid | `kc_27_both_radios_keep_the_value_the_next_start_uses` (acceptance) | `eff` after each step. FakeDevice: the values in the `apply …` entries of `FakeDevice::calls()` (public, V) once the start or burst has run. Mock: the next segment is heard or not (CH-4) | one radio not switched; `eff` differs from what is used |
| X2 | Mock, random (below) | `kc_27_random_settings_follow_the_radio_model` (acceptance) | after every operation `eff` equals the model | an interleaving nobody listed |
| X3 | a component's out-of-range gain, then a Session's valid frequency → admitted | `kc_27_a_components_refused_gain_does_not_block_a_frequency` | the entry's outcome, `eff` of both keys | the second half of KL-23 |
| X4 | components A and B of one Island share key `k`; `k = 5` to B; `Stop` of A; `k = 7` to A → B works with 5, `eff` shows 7, a later check sees 7 | `kc_27_an_islands_shared_key_shows_the_last_value_dispatched` | what B read in its step; `eff`. The same with A running gives the same `eff`: it is the shared key, not the drop | KC-27's second Ceiling no longer true |
| P1 | Mock (`ideal`, whose T0 is 0) in a Run, default Policy: the loss at T0 with a scheduled receive gain in the start's batch | `mr_20_a_refusal_before_the_loss_leaves_the_loss_as_the_end` (acceptance) | the Run's cause is `DEVICE_LOST`, abort mode, as without the update; delivered order: refusal (reason "MR-20: device lost"), then loss; `eff` is `v0`; one `rejected` row | the refusal ending the Run or hiding the loss |
| P2 | the same with a Policy that stops on `radio.COMMAND_REJECTED` | `mr_20_a_policy_on_refusals_is_the_first_cause_before_the_loss` | cause `COMMAND_REJECTED`; the mode raised to abort by the loss; the loss in `also`; `DEVICE_LOST` delivered | the first end or the escalation lost |

**X2's generator and model** are small on purpose. Only open-ended receive streams; only gains and frequencies on the grid and in range; no instants, no antennas, no finite segments; a transmit value is set either well inside a burst or well after its end and the closing gap, never near the edge. Under these limits the model needs: per receive stream, running or not; per transmit stream, a burst ahead or not; per key, the last value taken. A value is taken if its stream is stopped or has no burst ahead. Operations: `set` by the Session, an update by a component, `stop`, `start`, a burst. The test uses nothing of `Staging`, `Line`, `Bookings` or the description, and asserts that both sources had values taken and refused. What the limits leave out is in X1; the exact end of a burst stays with `Staging`'s own tests.

No random test on UHD: it shares `Staging` with the Mock, and a paced random test would need a second driver for the clock and still not show the races, which K6, K10 and U3 pin.

## 4. Python (`python/tests/test_easy_api.py`, on the Mock)

| # | Sequence → expected | Test | Assertion | Failure it catches |
|---|---|---|---|---|
| Y1 | the example of note 40 §1 → 2.0 GHz | line 1485, renamed `…_is_rejected_and_the_old_value_reads_back` | line 1499 turns round to `2.0e9`; `Rejected.entry` is still `admitted` with 2.45 GHz and the id its event names; lines 1500 to 1502 still show the radio at 2.0 GHz | the user-visible defect; a rewritten log |
| Y2 | `submit` of the same; `set(..., at=)` on a stopped stream | line 1507, extended | the getter gives 2.0 GHz, the entry stays `admitted`; `submit` raises nothing | cases 3 and 5 |
| Y3 | streaming, `start(frequency={0: a, 1: b})` | `test_ea_16_start_stops_on_a_provider_refusal_of_an_admitted_value`, extended | both channels read 2.0 GHz | channel 0 keeps the refused value |
| Y4 | stopped, `start(frequency={0: a, 1: b})`, `b` out of range; the same with `tx.repeat` | `test_ea_16_a_refused_value_stops_the_start_and_keeps_the_staged_ones`, extended | channel 0 reads `a`, channel 1 2.0 GHz; the later `start()` is heard at `a` (already there) | a rollback, or `b` kept |
| Y5 | a Session whose Policy stops on `radio.COMMAND_REJECTED`; the setter, and in a second Session `submit` | `test_ea_16_a_refusal_that_ends_the_run_raises_run_ended` | `RunEnded` with the Policy's cause; the Manifest has the admitted entry and the refusal | the documented exception wrong |

`crates/ezsdr-acceptance/tests/v58.rs:877` turns round as well: the antenna reads back as before the refused value. No new bench test is planned.

**Blind prediction** (step 0's UX check, before step 2). An agent that has read neither the specs nor these notes writes what it expects of: the example of §1; the same through `submit`; a start that fails in the device after the value was taken; both half-applied starts, of `rx.start` and `tx.repeat`; a refusal that ends the Run. A wrong prediction goes to the owner. The reviewers of these notes cannot do it.

## 5. Mutation rows

| Row | Mutant | Killed by |
|---|---|---|
| A11-1 | `refuse` does not fold first | C2 (d) |
| A11-2 | `refuse` ignores `inst` | K4, C1 |
| A11-3 | `refuse` removes the newest entry of the key, not the id | C2 (b), C1 |
| A11-4 | `fold` compares with `<` | C2 (d), C1 |
| A11-5 | `shown` lets the oldest pending entry win | C2 (a) |
| A11-6 | `dispatch_with` releases the lock between push and record | K6 |
| A11-7 | `ActionView` forwards before it restores | K7 (a) |
| A11-8 | `ActionView` does not restore | K1, K7 |
| A11-9 | `SinkView::emit_refusal` skips the root check | K7 (c), and a case in `rs_32_a_view_refuses_an_answer_outside_its_root` |
| A11-10 | `SinkView::emit_refusal` forwards as `emit_control` | a case in `event::tests::rs_34b_a_view_forwards_an_answer_with_its_action_and_a_control_event_without` |
| A11-11, 12, 13 | Mock, UHD, Sink: `emit_refusal` → `emit_answer` | M1, U1, S1 |
| A11-14, 15 | Mock: no refusal for a loss; none after a failed stage | M2, M3 |
| A11-16 | UHD: the loop drops the update after a loss | U2 |
| A11-17 | the Session's working copy (`pipeline.rs:1111`) starts from `settled` | K5 (b), K10 |
| A11-18 | `fold` reads the finished count for each entry | C3 |
| A11-19 | Module admission (`admission.rs:42`) reads `settled` | K5 (b) from a Module |
| A11-20 | UHD: `book` does not look at `lost_at` | U3 |
| A11-21 | Sink: return without an event when the clock fails | S2 |
| A11-22 | `effective()` returns `settled` | `kc_25_an_admitted_update_changes_the_configuration` |

No row for the schedule's working copy (`pipeline.rs:896`): it is made at arm, when nothing is pending, so the mutant is equivalent.

Rows whose anchors move with the code: P1394, N128-43a, N128-43b, N128-44a, N128-44b, N128-45, F25, F26, I145-23. `rules.py` finds any anchor missed here.
