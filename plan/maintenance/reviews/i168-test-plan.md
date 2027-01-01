# Test plan: #181 and #168

Goes with `brief.md` (sub-steps 0 to 3) and `draft.md` (the texts). **Every test of section 1 is written and passes**: those of sub-step 0 in `proto-181.diff`, on `main` = `aef9ca75`, which builds and passes by itself; the others in `proto-168.diff`, on top of it. "Before" is what the same test gave without the change it covers; it was run, not guessed. To be written still: the mutation rows (section 3, never run with the tool) and the bench tools (section 4). The decisions P1 to P11 of the plan's review (`dispositions.md`) are in it.

`a`, `b`, `c`: three booked starts in that order, `b` the one stopped; `d`: a start made after the stop. Files: `line` = `crates/ezsdr-radio/tests/timeline.rs`; `mock` = `crates/ezsdr-mock-radio/tests/mock_layout/rx_replay.rs` and `rx_replay/against_model.rs`; `uhd-host` = `crates/ezsdr-radio-uhd/src/provider/starts_tests.rs`; `uhd-replay` = `crates/ezsdr-radio-uhd/src/provider/replay/rx_tests.rs`; `parity` = `crates/ezsdr-acceptance/tests/parity.rs`; `uhd-run` = `crates/ezsdr-acceptance/tests/uhd.rs`; `python` = `python/tests/test_easy_api.py`; `python-script` = `python/tests/test_cancel.py`, a Session whose server is a script.
No test waits for the host: Rust tests run on a stepped or manual clock (2.16 on the UHD Module's own threads, without a wait for an instant), the Python ones on a radio with stepped time or a script.

## 1. Sequences, expected results and tests

### Sub-step 0: the wait behind a record that never began (#181)

| # | Sequence, and what must happen | Test | How it is seen | The failure it catches |
|---|---|---|---|---|
| 0.1 | Replay, at 1 000, 286, 250, 200 and 98 kS/s: a record is stopped at 8 instants of its lead, or refused by the device at 8, or runs to its end; the next, of 2 000 samples, is booked at once. It begins at an instant calculated in the test from `w_r` = 2 032 samples + 3 ms, and is recorded whole | `uhd-replay` `rm_40_the_record_behind_one_that_never_began_is_whole` (85 cases) | its origin to the tick; `rx_record_samples` is 2 000, no `LATE_COMMAND` | the sweep is longer than the lead and the plan does not know it; a record behind one that ran moves. **Before: 80 of the 80 behind one that never began stood `w_r` too early, and 18 came short** (at 98 kS/s 8 of 8 behind a stop, 8 of 8 behind a refusal); the 5 behind one that ran were right |
| 0.2 | The Mock, 1 MS/s: a record cut at sample 0, the next booked at once. It begins at the cut + `w_r` + the lead | `mock` `mr_46_a_start_behind_a_cut_at_sample_zero_waits_for_the_sweep` (replaces `mr_46_a_cut_at_sample_zero_does_not_add_the_host_call`) | the origin of its SampleClock, to the tick | the Mock keeps its own, shorter wait, or takes the host's 2 000-sample call |
| 0.3 | The same on both Providers at 98 kS/s, behind a stop. MockRadio has no case behind a refusal: it has no device that refuses a booked start (only the UHD Module calls `Line::refuse`). Every clock, block, event, `segments` row and counter is equal, all samples there | `parity` `rm_40_parity_the_record_behind_one_stopped_in_its_lead` | `alike_on_the_lattice` compares the two Runs | only one Provider is repaired. **Before: Mock 1 000 samples, UHD 0 and a `LATE_COMMAND`; with only the UHD Module repaired the origins differ** |
| 0.4 | Behind the shortest record that runs, 2 samples, at 1 MS/s and at 98 kS/s, the next begins where it does today: at the end of the readout, `w_r` and the lead | `mock` `mr_46_a_start_behind_the_shortest_record_waits_for_its_readout` | the origin of its SampleClock, calculated in the test; **passes on `main` too** | the repair adds `w_r` to a wait that holds it already |
| 0.5 | 2 000 random sequences at 1 MS/s, and 2 000 at 100 kS/s, where `w_r` (23.3 ms) is longer than the lead; one and two streams on one link | `mock` `mr_46_receive_replay_against_the_model`, `mr_46_receive_replay_at_a_low_rate_against_the_model` | rows, blocks, tails, counters and refusals equal the model's, whose `w_r` is its own | the repair moves anything else. **Before: the first fails at seed 225, the second at seed 879.** Floors for the low rate, counted: 1 000 ended by their bound, 300 by a stop, 200 waited for a readout, 500 over the link's rate, 50 freed by a stop, 10 stopped in the sweep |
| 0.6 | Everything else of receive Replay stays | `rx4_*`, `mr_46_*` unchanged | as today | |

### Sub-step 1: the shared line, the verb, MockRadio

| # | Sequence, and what must happen | Test | How it is seen | The failure it catches |
|---|---|---|---|---|
| 1.1 | `a`, `b`, `c` queued at 1, 12, 23 ms. `stop_start(b)` at 5 ms: `b` gone, `c` at 23. At 15 ms: `b` ends at 15, `c` at 23. At its end, 22 ms: `false`, nothing changed. A second time: `true`, the line equal to before. `c` stopped, then `d` at 23, at 7, without instant or at 40: begins at 24, 24, 24, 40. Starts without `samples`: stopped before or while running, the line takes another. Then the sequence of 2.2 on the line alone: `a` refused, `stop_start(b)`, a plain `Stop`, `d`: `d` at 13 ms, behind `b`'s 12 | `line` `rm_46_one_start_is_ended_alone` | the plan as (origin, end), `==` on the whole line, `streaming()` | another start moves; a second stop cuts `c`; `d` takes `b`'s instant (without the pin of `b` itself: 12); the stream stays "streaming" |
| 1.2 | 20 000 random lines of 3 to 27 commands: start, plain stop, `stop_start` (1 in 3), refusal, prune, in random order, four rates, with and without lead and call | `line` `rm_46_random_lines` | after every command **what the prunes handed back followed by what is still planned** equals the reference model's whole plan, and `streaming()`, `bound_end()` and the answer of `stop_start` equal the model's (section 2); nothing is excused. Apart from the model: no other segment changes at a `stop_start`; no later plain stop moves the segment behind; `d` begins the lead or more behind every stopped instant | any order of the operations 1.1 does not name; an empty plan, a segment lost or kept by a prune. It counts each case and fails if one is met 500 times or less (least met: 1 865) |
| 1.3 | A stop so late that the plan cannot be made (an overflow in the time sum) is an error and changes nothing; the next stop works | `line` `rm_46_a_planning_error_changes_nothing` | `==` on the whole line | the commands are stored before the plan stands. **Only the shared line can be reached:** it needs more than one sample a root tick, and the fastest radio of either Provider has one (`ideal` 1 GS/s on a 1 GHz root, `x3xx` 200 MS/s on 200 MHz). What each Provider does with the error, a refusal `RM-25: …`, is read, not run |
| 1.4 | The verb is registered as a `Command`; its param is one Int of at least 0 and nothing else, without `at` | `crates/ezsdr-radio/tests/radio_model.rs` `rm_12_the_verbs_compile_as_declared`, `rm_46_what_a_stop_rx_takes` | the returned id, or the text | a typo in the verb; a second param ignored; an `at` ignored in silence |
| 1.5 | The Mock as a receive Replay radio, one or two streams on one link, 2 000 random sequences at 1 MS/s and 2 000 at 100 kS/s with `stop_rx` of one of the last three starts before its beginning, in its record, in its readout and after it | `mock` `rm_46_receive_replay_with_one_start_stopped_against_the_model` | rows, blocks, tails, counters and refusals equal the model's | readouts of other streams move into the past; `b` is refused after the line was pruned, or not refused. Floors: 500 before, 40 while recording, 40 after the end, 100 readouts freed, at each rate (met: 3 084, 63, 90, 271; 3 177, 68, 82, 281) |
| 1.6 | A `stop_rx` that asks reaches a lost radio whose Run goes on: refused by name, answered `refused` | `crates/ezsdr-acceptance/tests/start_results.rs` `mr_20_a_start_in_and_after_the_losing_step` (one line added) | the kinds of the events in order | the caller waits for an answer that never comes |

### Sub-step 2: the UHD Module, and both Providers side by side

| # | Sequence, and what must happen | Test | How it is seen | The failure it catches |
|---|---|---|---|---|
| 2.1 | "Stop `b`, set the gain, start `d`" before **every** taking of the `streams` lock by uhd-rx from `b`'s booking on; `d` at `b`'s instant, 20 ms before it, or without one; `b` alone, behind a segment that runs, or behind one the device refused, which a plain `Stop` then cuts; with and without an LO that locks late, so also while `b` is being configured and while it waits for its LO. The stop asks and has its one answer, with `b`'s instant; `b` is answered `not_started` or had begun; `d` is answered `started`, with its own gain, behind `b`'s instant; nothing else is refused | `uhd-host` `rm_46_one_stopped_and_another_booked_before_every_lock` | the answers by Action id, the origin in the plan, the last `apply` the fake device saw | uhd-rx takes `d` for `b`: wrong gain, `started` for `b`, no answer for `d`. **Before the pin of `b`'s own instant: 324 of 1 626 wrong; with it 0** (row 1 of the review) |
| 2.2 | The same case by hand: the device refuses the finite `a`, uhd-rx has given `b` to the device; `stop_rx(b)`, plain `Stop`, gain 20, `d` | `uhd-host` `rm_46_a_stopped_start_keeps_its_instant_behind_a_refused_one` | the answers in order (`planned:9`, `refusal:9`, `planned:500` for the stop, `not_started:1`, `started:2`), `d`'s origin after `b`'s, the device calls | as 2.1. **Before: `started` for `b`, nothing for `d`, which stood at `b`'s very instant, gain 10. After: `d` 15 ms behind it, gain 20** |
| 2.3 | The device is lost just before or just after a `stop_rx` that asks, `b` begun or not. After the loss: refused `UR-29: the device is lost` and answered `refused`; before it: answered `planned`, and the rest as a plain `Stop` leaves it | `uhd-host` `rm_46_a_loss_before_and_after_it` | the answers and refusals beside those of a plain `Stop` | a stop booked on a lost device; a start answered twice; a stop answered twice or not at all |
| 2.4 | Replay: `b` is stopped before every taking of the lock in the owner's turn that configures it, sizes its record and commands the radio, `b` untimed or 100 ms ahead, **one channel and two**; then a record of 10 000 samples | `uhd-replay` `rm_46_a_record_stopped_before_every_lock_of_the_turn_that_begins_it` | no refusal, one answer, no `replay_record` of 0 bytes, 10 000 samples, the last command at `d`'s origin | the record's length is read from a start that no longer says it. **Before, one channel: 2 of 12 refused with `UR-2c: record: length 0 …`; now 0 of 24**, 6 of them after the radio's command (row 2 of the review) |
| 2.5 | Replay at 1 000, 286, 250 and 98 kS/s: `b` booked 100 ms ahead and stopped at 16 instants down to 0.1 ms before it, then `d` at its instant, 20 ms before it, or without one | `uhd-replay` `rm_46_a_record_stopped_and_another_booked` (192) | `d` exactly `w_r` + 10 ms behind `b`'s instant, whole; one command at its origin; nothing refused | the sweep is not waited for; `d` takes `b`'s place |
| 2.6 | Replay, three records: `b` stopped at 30 instants from its booking to after its end. `a` and `c` whole at their origins; of `b` what it had recorded; refused once it reached its end | `uhd-replay` `rm_46_the_record_behind_a_stopped_one_keeps_its_origin` | the commands' instants, `rx_record_samples` within one DRAM word | `c` moves, or loses samples |
| 2.7 | Replay, two records: `stop_rx(b)`, plain `Stop`, `d`, at 50 instants | `uhd-replay` `rm_46_a_record_stopped_then_a_plain_stop_and_a_start` | `d` not before `b`'s instant, whole | the plain `Stop` frees `b`'s instant |
| 2.8 | Both Providers, host path: three starts, `b` stopped at 8 instants, twice, then `d`, and **once more at 150 ms, when `c` has ended and the line is pruned** | `parity` `rm_46_a_stopped_start_is_alike_on_both_providers` | `segments` rows equal each other **and** the numbers written in the test; the same refusal text, three times where `b` had run to its end; the same number of samples | the two Providers decide differently; T1 is silent once the line is pruned |
| 2.9 | The same on receive Replay, 12 instants: in `b`'s wait, lead, record and readout | `parity` `rm_46_a_stopped_record_is_alike_on_both_providers` | every block, clock, event, row and counter equal | as 2.8 |
| 2.10 | Two Replay streams share the link's readouts; `b` is the first of them, stopped at 9 instants | `parity` `rm_46_a_stopped_record_in_front_of_another_streams_is_alike` | the same | the other stream's readout begins before the stop that let it |
| 2.11 | Wrong params, an `at`, a transmit stream, the device's node; an id of no start | `parity` `rm_46_the_refusals_are_alike` (9) | the same text on both after the prefix; the last is silent; the booked start is untouched | a text, or a silence, on one Provider only |
| 2.12 | The Run ends, orderly or by an abort, 1 ms after a stop that asks: `b` waiting, `a` running, `b` running; host, and Replay with one record | `parity` `rm_46_the_run_ends_right_after_a_stopped_start` | the stop's one answer with its instant; the `segments` rows and ends | a stopped `b` leaves a row, or is cut again by the end; an answer that is lost with the Run |
| 2.13 | A stream that nothing reads: a start without `samples` is stopped and another taken, and that one is stopped three times, before its beginning, after it and long after it. **A finite start, 9 500 samples to 230.5 ms, that nothing stopped runs out: stopped at 231 ms, still on the line, and at 301 ms, when it is pruned** | `parity` `rm_46_a_stream_nothing_reads_is_stopped_alike` | no refusal on either; the stop that asks is told no instant | a start that ran out is refused although nothing of it was received. **Before: the Mock did not find the start, and refused the next** (row 6 of the review) |
| 2.14 | 20 000 samples at 26 ms and a start without `samples` behind them: a `stop_rx` that asks is told 61 ms, a second one and one that names no start no instant; of the one that runs 26 ms; **of a start without `samples` that runs, its origin 110 ms**; one that is refused is answered `refused`; a question that is no Bool is refused, and not answered | `parity` `rm_46_a_stop_that_asks_is_told_where_its_start_stood` | each refusal and answer by Action id with its instant, equal to written numbers on both | the instant of another start; an answer beside a refusal; none at all, or none for one that runs |
| 2.15 | Two receive streams of one radio: the second start of `rx/s0` is stopped before it begins or while it runs; named on `rx/s1`, whose start it is not, it ends nothing | `parity` `rm_46_a_stop_leaves_the_other_host_stream_alone` | the rows of both streams equal written numbers; all 51 000 samples of the other stream; equal blocks | a start is looked up by its id alone; the other stream is cut or moves |
| 2.16 | A real Run on the UHD Module, its threads and the fake device: `start_rx`, then a `stop_rx` that asks, 50 times. Its one answer is there when `submit` returns | `uhd-run` `rm_46_the_answer_to_a_stop_rx_is_there_when_its_submit_returns` | the events read right after the `submit` | the answer comes later than the call, and 3.11 raises for nothing |

### Sub-step 3: Python

| # | Sequence, and what must happen | Test in `python` | The failure it catches |
|---|---|---|---|
| 3.1 | Three queued starts at 16, 41, 66 ms; `b` stopped before, in and after it, twice: the segments are (16, 26), (66, 76), or with (41, 45) between, or all three and `Rejected` with T1 both times. The gain keeps the last value. No warning | `test_rm_46_stop_ends_one_start_and_leaves_the_others` | `c` moves; values are set back; a stopped start is told as an event |
| 3.2 | A plain `stop()` in `a`, then `stop(each)`, then `cancel(each request)`: 4 000 samples of the first, `None` for the others, silence after | `test_rm_46_a_plain_stop_then_each` | a start cut by a plain stop is refused; something still begins |
| 3.3 | Starts without `samples`, booked and running, are ended by `stop(b)` | `test_rm_46_a_start_without_samples` | the stream stays on, and the next `start()` is refused |
| 3.4 | `d` at `b`'s instant, 30 ms before it, without one, 20 ms behind it: begins at 66, 66, 66, 71 ms; **one** message for each that waits (today's for a timed one, T7 for one without an instant), none for the last | `test_rm_46_no_start_begins_before_the_instant_of_a_stopped_one` | two messages, or a silent wait (row 7 of the review) |
| 3.5 | T7 and its instant in ten situations, on a start without an instant: it comes after `b` was stopped ahead of its beginning (also followed by a plain `stop()`; with two of three stopped; without `samples`; without `samples` and `at`; moved by the radio behind a long segment that is stopped too; with a refused start behind it that is stopped by its entry), and not when `b` ran, when its instant has passed, when another start is booked behind it, for another stream, or for the start after the one told. It is told when the start is booked and before the call waits: made an error, it is raised at once, the start stays booked and its values set. A start the radio refuses (a Replay radio without `samples`) is not told to wait. One made with `Session.submit` is not counted: the next `start()` is still told | `test_kl_75_only_a_start_that_waits_for_a_stopped_one_warns`, `…_it_is_told_once_the_start_is_booked_and_before_the_wait`, `…_a_start_the_radio_refuses_is_not_told_to_wait`, `…_a_start_made_with_submit_is_not_counted` | a warning without a wait, or in place of the refusal; the instant of the wrong start; a long wait in silence. **Before the radio answered (2.14): silent in two of the ten, in one a wrong instant** |
| 3.6 | 11 wrong arguments: a number, an instant, a plain `Stop`'s entry, `b.copy()`, `dict(b)`, JSON; an entry the Kernel rejected, one raised in another Session, one of another stream, another Session's with the same Action id: an `Error` ending in `(RM-46)`, nothing sent, no time passed; inside `aligned` refused. `copy.deepcopy(b)` is taken | `test_rm_46_what_is_no_start_of_this_stream_is_refused_before_anything_is_sent` | another Session's start is stopped (row 4 of the review) |
| 3.7 | `e.entry` of a start that raised `Rejected` is taken, and ends nothing when the radio had refused it; the next `start()` waits for nothing, also when the refused one was the only start of its Session | `test_rm_46_the_entry_of_a_rejected_start_is_taken` | the running stream is stopped in its place. **Before: the next `start()` raised a bare `ValueError`** |
| 3.8 | `cancel` of a request partly filled, not begun, filled, timed out, refused by the recorder (`Rejected`), and made and cancelled through `Output`; each twice; another Session's or output's, also when already cancelled; a start's entry; `None`; inside `aligned` | `test_ea_17k_cancel_withdraws_one_request` | another request is withdrawn; an `AttributeError`; a cancelled handle answers in the wrong Session (row 5 of the review) |
| 3.9 | The help text's example, `b` begun or not, host at 1 MS/s and Replay at 200 MS/s: `rc` is whole | `test_ea_17k_requests_with_at_keep_a_stopped_segment_out_of_the_next` | the text promises what does not work |
| 3.10 | `_timed_out` → `_ended` in `python/tests/test_cancel.py` (three lines); all else of the timeouts there unchanged | the tests of EA-17f | the timeout's own cancel changes |
| 3.11 | `stop(b)` reads the one answer with its own id and the outcome `planned` out of the events that came with its `submit`, and asks the server once. None, another Action's, another outcome, or two: an `Error` that says the stop was sent and how many answers there were. The Run ends in the `submit`: `RunEnded`, as for any call | `python-script` `StopReadsItsAnswer` (3 tests) | a wait without an end for an answer that never comes (P1 of the plan's review); another's answer taken for its own |

## 2. The independent reference models

- **`RefLine`** (`crates/ezsdr-radio/tests/generator/model.rs`, a sweep over a heap of commands; it shares no code with `Line`) gains `stop_start`, `fixed` (the origins a `stop_start` has fixed, by start) and `stopped`. It is written another way on purpose: it keeps the fixed origins as numbers and skips a stopped start, where the line raises `ready` and keeps the start as a refused one of no sample. It keeps every segment; 1.2 puts those the line handed back in front of its plan, so nothing may be missing. Used by 1.2.
- **`ref_replay`** (`generator/ref_replay.rs`, the receive Replay radio as a list of intervals) takes `Op::StopStart { back }` and counts what was stopped before it began, while it recorded, and after its end. `replay_stopping_one(seed)` turns half of the `Stop`s of `replay(seed)` into `stop_rx` and puts one behind half of the starts, with its own salt, so the sequences of `replay` stay. Used by 1.5. With sub-step 0 its terms change (one packet, 3 ms) and carry a rate (`ReplayTerms::at`), and its `w_r` is calculated from them. The low rate is **100 kS/s and not the 98 the review asked for**: the model counts its sample grid from T0, and the rig's T0 is not on that of 98 kS/s. 98 kS/s is covered by 0.1, 0.3 and 0.4.
- **Not extended:** the host-path differentials of the Mock (`crates/ezsdr-mock-radio/tests/timeline.rs`) and of the UHD Module (`provider/control/differential.rs`, `provider/rx/differential.rs`); their matches say `unreachable!` for the new operation. 2.1 runs every lock position for that path and 2.8 compares the two Providers with written numbers. The plan's review asked for no more there.

## 3. Mutation rows

Only through `remote_mutate.py`; none was run with it. The rows of sub-step 0 land with it; those of 1 to 3 run once, before their one landing, since some rows of sub-step 1 are killed by tests of sub-step 2. Each `old` occurs exactly once in the prototype by the project's own matcher (`plan/maintenance/tools/anchor.py`); `⏎` is a line break with the source's indentation.

**Existing rows whose anchor moves** (9 of 7 316; ids, tests and meaning stay, except where said)

| Row | New `old` → `new` |
|---|---|
| RX2-40 (0) | `return Ok(Line::off(timeline::Stream { call: self.profile.rx_replay_spp() as i64, ..stream }));` → `return Ok(Line::off(stream));`; filter: the test of 0.2 |
| RX4-47 (0) | `Line::off(timeline::Stream { call: ezsdr_radio::x3xx::RX_REPLAY_PACKET_SAMPLES as i64, ..stream })` → `Line::new(stream)` |
| N44-2c-24 (1) | `if ezsdr_radio::is_start_rx(ns, verb) \|\| ezsdr_radio::is_stop_rx(ns, verb) => self.refuse_start_rx(id, reason, at),` → the same guard with `{ self.record_rejected_action(name, reason, at); Ok(()) }` |
| RX4-49 (2) | with the line after it: `super::replay::rx::release(&self.core, &mut streams, now);⏎for k in rx {` → `for k in rx {` |
| N44-3a-3 (2) | with the lines after it, up to `let stream = stream_key(Dir::Rx, k);` |
| P543 (3) | `session, target = self._session, Target.resource(self._radio, f"{self._direction}/s{self._number}")` → `…, Target.resource(self._radio, self._direction)` |
| P10F4-1 (3) | `return self._cancel(handle, start, f"timed out after {timeout} s and was cancelled")` → `handle._ended = "timed out"⏎return None, True` |
| P10F4-4 (3) | `if not missed and artifact.get("partial"):⏎handle._ended = ended` → `if False:⏎handle._ended = ended` |
| P10F4-9 (3) | `if handle._ended is not None and not ended:` → `if False:` |

**New rows** (file as in the brief; the test that must fail)

| Row | `old` → `new` | Killed by |
|---|---|---|
| I181-1 Mock | `call: self.profile.rx_replay_spp() as i64, ..stream` → `call: 0, ..stream` | 0.2 |
| I181-2 `control.rs` | `call: ezsdr_radio::x3xx::RX_REPLAY_PACKET_SAMPLES as i64, ..stream` → `call: 0, ..stream` | 0.1 |
| S168-01 `timeline.rs` | `if segment.instant(bound)? <= stop.e =>` → `<` | 1.1 |
| S168-02 | `None if segment.cut.is_some() => return Ok(true),` → `None if false => …` | 1.1 |
| S168-03 | `&self.plan[at..self.plan.len().min(at + 2)]` → `&self.plan[at..at + 1]` (the one behind is not pinned) | 1.1 |
| S168-04 | the same → `&self.plan[at + 1..self.plan.len().min(at + 2)]` (`b` itself is not pinned) | 1.1 |
| S168-05 | `item.seq == seq && item.e > stop.e` → `>=` | 1.2 |
| S168-06 | `(Kind::Start { bound: Some(0) }, true)` → `(Kind::Start { bound: None }, true)` | 1.1 |
| S168-07 `radio/lib.rs` | `if timed {` → `if false {` | 1.4 |
| S168-08 | `if params.len() == 1 && key.as_str() == RX_START_ACTION` → without the count | 1.4 |
| S168-09 | `key.as_str() == RX_START_ACTION && *n >= 0` → without the sign | 1.4 |
| S168-10 Mock | `self.rx_replay_release(now)?;⏎let stop = Item` → `let stop = Item` | 1.5 |
| S168-11 | `self.rx[k].ran_out.extend(action);` → `let _ = action;` | 1.5 |
| S168-12 | `Ok(ended) if ended \|\| !linked =>` → `Ok(ended) if ended =>` | 2.13 |
| S168-13 | `self.rx[k].actions.insert(seq, id);` → only `if self.rx[k].linked()` | 2.13 |
| S168-14 `control.rs` | the look at `lost_at` followed by `let now = self.core.now();` → `if false` | 2.3 |
| S168-15 | `super::replay::rx::release(&self.core, &mut streams, now);⏎let stop = Item` → `let stop = Item` | 2.10 |
| S168-16 `core.rs` | `state.ran_out.extend(ran_out);` → `drop(ran_out);` | 2.8 |
| S168-17 `replay/rx.rs` | `.filter(\|_\| planned(&streams))` → nothing | 2.4 |
| S168-18 `session.py` | `if not isinstance(start, StartEntry):` → `… dict):` | 3.6 |
| S168-19 | `if start._run != session.run_id:` → `if False:` | 3.6 |
| S168-20 | `if at is None:⏎self._tell_held(` → `if True:⏎…` | 3.4 |
| S168-21 | `if of == (call, "rx") and action != ours)]) in stopped:` → the same without `in stopped` | 3.5 |
| S168-22 | `return None if handle._ended is not None else self._session._cancel(` → `return self._session._cancel(` | 3.8 |
| S168-23 Mock | `if ezsdr_radio::is_start_rx(ns, verb) \|\| ezsdr_radio::is_stop_rx(ns, verb) => params,` → without `is_stop_rx` | 2.14 |
| S168-24 | the guard of N44-2c-24 → without `is_stop_rx` | 1.6 |
| S168-25 | `self.lines.line(Self::rx_key(k)).filter(\|_\| linked);` → without the filter | 2.13 |
| S168-26 | `booked.is_some() && segment.by == booked` → `segment.by.is_some()` | 2.14 |
| S168-27 `control.rs` | `if ezsdr_radio::is_start_rx(ns, verb) \|\| ezsdr_radio::is_stop_rx(ns, verb) => (Some(params), "command"),` → without `is_stop_rx` | 2.14 |
| S168-28 | `let outcome = if matches!(ended, Ok((true, _))) { streams.asked.plan(id) } else { None };` → `let outcome = streams.asked.plan(id);` | 2.14 |
| S168-29 `core.rs` | in the line `let origin = self.line(stream)…`: `segment.by == Some(seq)` → `segment.by.is_some()` | 2.14 |
| S168-30 `session.py` | `self._number), {})[action] = at["ticks"]` → `… = 0` | 3.4 |
| S168-31 | `if len(answers) != 1:` → `if not answers:` | 3.11 |
| S168-32 | `(e["payload"]["action"], e["payload"]["outcome"]) == ours]` → `e["payload"]["outcome"] == ours[1]]` | 3.11 |
| S168-33 | `if of == (call, "rx") and action != ours)]` → without `and action != ours` | 3.5 |
| S168-34 `timeline.rs` | `None => items.push(stop),⏎}⏎self.plan = self.replan(&items, None)?;⏎self.items = items;` → the same with `self.items = items.clone();` before the plan | 1.3 |

**Shown failing by hand**, each wrong line alone in a throwaway copy with a build directory of its own, at the assert named; no mutation tool was used:

| Wrong line | What failed |
|---|---|
| I181-1; I181-2 (and `main`'s production code, which lacks the 3 ms too) | 0.2 at its origin and 0.5 at seeds 225 and 879; 0.1 in 80 of 85 cases. 0.4 passes, as it must |
| S168-04 | 1.1: `d` at 12 ms, not 13 (and 2.1, 2.2, as before the pin) |
| S168-12 | 2.13, "no refusal, and no instant where nothing begins": both stops of the start that ran out are refused |
| S168-16 | 2.8, "stopped at 81 ms: ezsdr.radio.uhd.segments": 2 refusals, not 3 |
| S168-17 | 2.4, the state before |
| S168-34 | 1.3, the line has changed |
| P1: waiting again; S168-31; S168-32; any outcome taken | 3.11, in each case: no `Error`, or another text |
| P2: T7 told before the `submit`; told after the wait; S168-33 | 3.5: the refused start is told to wait, and nothing is booked; no warning is raised; silence in the ten situations |
| S168-20; S168-21 (new anchors) | 3.4, two messages for a timed start; 3.5, a warning although another start is booked behind |
| P6: a prune that hands back one segment too few; one that drains one too many; an empty plan; `true` for a start that ran out | 1.2, "what was handed back and the plan" (three), "whether anything was left to end" (the last). **The first passed the test as it was before the review** |

For the other rows the test named is the expected one.

## 4. The bench row (row 14; **not run**; receive only, no attenuator)

**What it asks:** does a receive start that is sent while the instant of a cancelled one is still ahead begin exactly where it should?

| Part | Trials | Passes when | Then |
|---|---|---|---|
| **(i), first bench day, blocks the release of v4.0** | the next start **15 ms** and **100 ms** behind the cancelled instant | every trial passes | nothing to change; "not measured" leaves UR-26 and KL-75. A failure is repaired before the release (draft 4.6 says what a repair may do) |
| (ii) | the next start **at** the cancelled instant, **20 ms** and **500 ms** before it | every trial passes | ask the owner whether to lift KL-75. A failure keeps KL-75 and blocks nothing |

- **Tool 1, the device alone** (sub-step 2, about 80 lines): `hw_168_start_behind_a_cancelled_one` beside `hw_67_stop_before_origin` (`crates/ezsdr-radio-uhd/tests/hardware.rs:514`), its trial beside `cancel_trial` (`tests/common/iii.rs:1231`), its rehearsal beside `iii_n67_cancel_probe_rehearses_on_the_fake` (`tests/fake.rs`). One trial: `rx_start` 1 s ahead; 100 ms later the untimed `rx_stop`; at once `rx_start` at the cancelled instant + the offset; read until the first block. **Pass:** its first sample is at the asked instant to the tick, no block came before it, no call and no read failed. 1, 10 and 100 MS/s, one and two channels in one streamer, both parts, ten each: 300 trials, about 8 minutes a board (INFERRED).
- **Tool 2, the whole path** (sub-step 3, about 30 lines): step `cancel` of `plan/phase8/tools/bench_v40.py`, `--mock` first, then the X310, then with `--rx-replay`. `b` 1 s ahead, `stop(b)`, `cancel(rb)`, `c` 100 ms behind it with `at`, and once more without. **Pass:** each capture of `c` is whole, no `LATE_COMMAND`, no warning but T7 for the start without `at`; 20 times each at 1 MS/s. For a Replay radio this is the only check of (i).
- To run again on the same day: `hw_8c_rx_replay_module`, for #181. N3xx and X4xx: nobody has one here; INFERRED, the same FPGA core.

## 5. What no test covers

- Thousands of starts in one Run: the maps are thinned by the same calls as `snapshots` and `configs`, and `ran_out` grows by one id a start (marked `shortcut:` in both Providers). 1 300 starts, each stopped, were run once by hand on the simulated radio: every one answered.
- What each Provider does with a planning error of `stop_start` (1.3): no radio of theirs can reach one.
- Two radios in one Session, except for the text T3. A component that sends the verb.
- The rest of the wait right behind a stopped instant, which Python does not tell (draft 1.4): at most 5 ms at 1 MS/s.
