# Note 44, step 4: the Python tests

For the [test plan](44-test-plan.md) of [note 44](44-when-a-call-returns.md) (§n is its section). Lines are of `1beffd2d`; `E` = `python/tests/test_easy_api.py`, `T` = `python/tests/test_telling.py`.

## 1. The 36 tests that change

Step: 2d is the text of the on-time refusal; 4a tests fail because a call now waits, 4b tests because a passed instant is refused. Found by running the old tests on the prototype with and without 4b; all of the first 27 pass there in the new form. The last nine (`C` = `test_cancel.py`, `M` = `test_capture_memory.py`, `S` = `test_example_server.py`, `X` = `test_examples.py`) were found by running every Python test on 4a. "Booked" = with `wait=False`. The mutation rows named must still die.

| Test | Step | New form, new expectation | Kept | Rows |
|---|---|---|---|---|
| `E:353` `test_ea_16_a_transmit_value_for_a_booked_stream_is_rejected_and_the_burst_keeps_its_value` | 4a | the `repeat` is booked | the value is refused before the start, the burst keeps its own (offset 0) | – |
| `E:366` `test_ea_16_a_transmit_value_after_a_stop_waits_for_the_in_flight_window` | 4a | refused in the window after a booked `stop`; added: taken at once after a `stop` that waited | refused while it plays; taken after the window | – |
| `E:1107` `test_ea_16_repeat_at_an_instant` | 4a | the `repeat` is booked | 1,045 samples of silence, then the waveform's first; the entry's `at`; no `TIME_ERROR` | – |
| `E:1123` `test_ea_16_a_repeat_that_cannot_start_at_its_instant_raises_and_sends_nothing` | 2d | "RM-14: the transmission cannot start at its instant" | all else | LR16 |
| `E:1163` `test_ea_17_a_capture_before_the_first_segment_of_a_session_raises` | 4b | the passed instant raises `ezsdr.Error`, no `CaptureGap`; added: a booked start at `t`, a capture from `t` − 1 ms → `CaptureGap` | "starts 1.000 ms after the asked instant", in the added part | – |
| `E:1169` `test_ea_17_a_capture_of_a_segment_that_began_on_time_is_not_late_after_a_stop_or_a_later_start` | 4a | the three starts are booked | both rates off the lattice; read after a stop, after a later start | LR18 |
| `E:1192` `test_ea_17_a_capture_of_an_earlier_segment_s_instant_served_by_the_next_is_late` | 4b | both starts are booked | `CaptureGap` for the second | LR36 |
| `E:1208` `test_ea_17_a_capture_at_the_start_s_instant_is_not_late` | 4a, last part 4b | the two timed starts are booked; after the untimed one `t` has passed → `ezsdr.Error`, no `CaptureGap` | on time: the samples; a late start: `CaptureGap` | – |
| `E:1340` `test_ea_17h_the_last_of_many_queued_segments_is_captured` | 4a | the 16 starts are booked | the bound on the time | RX5-13 |
| `E:1378` `test_ea_17h_two_queued_segments_are_both_captured` | 4a | both starts are booked | both shapes, the time beyond its own terms | – |
| `E:1420` `test_ea_16_rx_stop_then_start` | 4a | 4 clocks: `connect` returns after the first began. The captures lie on the last three, from sample 2,000 after a start that waited, from 0 after the last, now booked. The late start is `clocks[2]` | timeouts while stopped, the refusal while streaming, the lead, three captures written | – |
| `E:1468` `test_ea_16_repeat_uses_stream_membership_without_setting_it` | 4a | the parameters hold the question too | kinds, verbs, target | – |
| `E:1700` `test_ea_16_rx_start_retunes_a_stopped_stream` | 4a | the repeat is heard from sample 0: the 24 zeros are over | the retune, the log's order | – |
| `E:1766` `test_ea_16_a_refused_value_stops_the_start_and_puts_back_the_ones_already_taken` | 4a | the same | the values put back, the log | A11-23 |
| `E:1826` `test_ea_16_a_value_set_while_finite_segments_run_and_wait_is_for_the_next_start` | 4a | the second start is booked | the queued segment keeps its value | – |
| `E:2532` `test_ea_16_start_samples_is_checked_before_anything_is_sent` | 4a | fixture; the parameters hold the question too | the refusals send nothing; a JSON int | – |
| `E:2582` `test_ea_16_start_takes_values_keyed_by_channel_number_or_name_and_sends_them_in_order` | 4a | fixture | the order of the values | N47S3-30 |
| `E:2609` `test_ea_16_start_stops_at_the_first_rejected_call` | 4a | fixture | nothing is sent after the refusal | – |
| `E:2617` `test_ea_16_switch_sends_a_marked_repeat` | 4a | fixture; mark and question | target, verb | N47S5-47 |
| `E:2638` `test_ea_16_a_switch_the_provider_refuses_raises_rejected` | 4a | fixture; the `switch` is booked (below) | `Rejected` with the radio's event | N47S5-95 |
| `E:2646` `test_ea_16_second_plain_repeat_on_a_playing_stream_raises_rejected` | 4a | fixture; both are booked (below) | the same | N47S5-48 |
| `E:2718` `test_ea_17h_the_default_timeout_counts_what_is_booked` | 4a | fixture; every start is booked | every figure | RX5-9 to 12, 14, 16 |
| `T:213` `test_ea_16c_an_event_is_told_once_by_the_next_waiting_call_and_never_by_a_sending_one` | 4a | the `sdr.stop` of the transmit stream is booked: one that waits tells | all else | TL01, TL02, TL03 |
| `T:434` `test_ea_16c_a_healthy_session_warns_nothing_and_asks_nothing_more` | 4a | `repeat` sends `submit`, `wait_for`, `advance` | no warning, every other count | – |
| `T:547` `test_ea_16c_a_late_capture_keeps_the_pending_event_and_its_pieces_warn` | 4b | the late capture stands behind another one, its instant still ahead when asked | both warnings, the text | TL34 |
| `T:561` `test_ea_16c_a_late_timed_start_is_warned_of` | 4b | the capture at the start's passed `at` raises `ezsdr.Error` | one warning and its text, now from `start` itself | – |
| `T:574` `test_ea_16c_a_healthy_start_is_not_warned_of` | 4a | the first timed start is booked; the events without `START_RESULT` | no warning, no late event | LS13 |
| `C` `test_connect_session_spec_and_inputs_have_the_shape_of_run` | 4a | one `advance` to T0 + 1 ms behind each `connect` | both connects' requests and bodies | P10F4-15, P10F4-16 |
| `M` `test_ea_17_a_gap_is_a_capture_gap_and_nothing_is_read` | 4a | the request at 2 ms, the fault at 4 ms | 2,000 and 3,000 samples around the gap, no read | N73S4-5, N73S4-18 |
| `M` `test_ea_17_pieces_split_at_a_gap_and_at_a_restart` | 4a | the same | the pieces' starts and lengths | – |
| `M` `test_ea_17_a_timed_out_request_that_never_started_is_cancelled_on_the_server` | 4a | asked at 2 ms, a block boundary | no artifact; the cancel in the log | – |
| `M` `test_ea_17_a_late_event_of_a_cancelled_request_does_not_come` | 4a | the same | nothing is written later | – |
| `S` `test_ea_17_queued_captures_record_the_gap_between_them_and_pieces_skips_it` | 4a | `listening` stands at 8 ms (was 6): `repeat` waited | the omitted gap at the third's head | – |
| `S` `test_ea_17_a_timed_capture_whose_at_is_in_an_omitted_stretch_records_it_as_a_leading_gap` | 4a | the same; the expected tick is computed from `at` | the gap runs from `at` | – |
| `X` `test_the_readme_s_programs_run` | 4a | at least 999 sample periods: the first sample is at the call's instant | the programs run; the peaks | – |
| `T` `test_ea_16c_close_tells_that_the_session_had_ended` | 4a | the fault at 10 ms, behind `connect`'s return | told once; a close before the fault is silent | TL36 |

- **Fixtures** (`E:2504`, `E:2683`): the connection answers `wait_for` with the `START_RESULT` of the last submit (`refused` for the refused one) and `advance`; the envelope has `timing`.
- **Booked on purpose:** a call that waits also raises from the answer, with the same event, so N47S5-95 and N47S5-48 would live in the old form (run on the real server, with the reply's refusal ignored in memory).

## 2. New tests of the client

Table-driven, `sdr.now` exact, on MockRadio unless a *peer* is named: a scripted connection as `scripted()` (`T:78`), for orders of reply and events that MockRadio cannot make. Each row of §16's table that names a client call is a row of one of these, and:

| Test | Rows |
|---|---|
| `test_ea_16i_a_call_returns_after_its_effect` 4a | each call of §3, then the next operation at that instant is taken. Expected (run on the prototype): `send` of 1, 32, 33 samples at 1 MS/s (`x3xx`) 6.019, 6.047, 6.037 ms; of 1, 20, 100 at 1 kS/s (`ideal`) 8, 24, 105 ms. `stop` 11.047 ms, at 1 kS/s 36.0, on transmit Replay 90.753; `sdr.stop("radio")` with streams of 1 and 10 MS/s, in either order, 11.047. `start(samples=n)` returns 5 ms before sample 0 (`x3xx`), at it (`ideal`). `stop` of a receive stream or an output: at once. *Peer* whose reply and first sample come late: the instant it is asked to advance to counts from the answer's `at` (`send`, `repeat`), from the reply (`stop`) |
| `test_ea_16i_the_answer_decides` (peer) 4a | the values go back: a Kernel refusal, which has no ID; `refused`, its answer in the reply's batch or a later one; a `CoercionWarning` made an error. They stay: `not_started` or `uncertain` with the refusal in the reply (a call that waits raises, a booked one warns later); `planned`, then a refusal, in the reply or later (warns once, at `close` at the latest); a `TransmitWarning` made an error; a cancellation without a refusal; an unknown outcome (as `uncertain`). Also a stranger's refusal in between, an answer that `events` gave already, the Run's end. Each waiting, with `wait=False`, and in a block (4b) |
| `test_ea_16d_waiting_calls_tell` 4a | each call that waits tells the pending events; `wait=False` and `rx.stop` do not |
| `test_ea_16i_a_block_waits` 4b | a near start fails under a far one → raises before the far instant, the other stays booked; the answers in reverse order; a call's own `at`; `wait=False` on one call; `aligned(at, wait=False)` over `wait=True`; the end of a `send`; only requests; an exception inside |
| `test_ea_16i_what_only_waits_is_refused_in_a_block` 4b | `sleep`, `wait_until`, `wait_for`, `run`; a `wait` that is no `bool`, inside and outside |
| `test_ea_17j_a_passed_instant` 4b | §16's row, also with the instant from `aligned`, and `rx.start` on receive Replay |

**Mutation rows:** the values go back on any refusal; a gap of 3 samples, or none, in `send` and in `stop`; the first stream's end for the radio's; 1 ms added with `samples`; each case of a passed `at`; one cursor for all calls; a block that raises last, or does not wait; each of the four calls taken in a block.

## 3. New refusals, against EA-16c

EA-16c: "What was asked and not done raises". Each text says what to call instead (§10).

- Refused, so a call that waits raises: a marked `send` that is late, a passed `at`, a call in a block that only waits, a start after a loss, a cancelled switch, an unsent booking abandoned. In a raw `submit`: a question that is no `bool`.
- Warns: a `Stop` that a Replay port does not confirm. `stop` or the next call that waits tells it (§4).
