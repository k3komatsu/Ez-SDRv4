# Note 44, steps 2 to 5: brief and test plan

For [note 44](44-when-a-call-returns.md) (§n is its section), revised after two reviews as [decided](reviews/44-test-plan-dispositions.md) on 2026-12-28. Python tests: [44-python-tests.md](44-python-tests.md). Lines are of `1beffd2d`: step 2a, done. Steps 2b to 4 are risky (identity, lifecycle, the fake and hardware boundary).

`R/` = `crates/ezsdr-radio/`, `M/` = `crates/ezsdr-mock-radio/`, `U/` = `crates/ezsdr-radio-uhd/src/provider/`, `T/` = `U/tx/tests/`; a bare `:n` is in the file named before it. A **start** is a `send`, `start_repeat` or `start_rx`. It **asks** with `radio.report_start: true`; `radio.START_RESULT` is its **answer**. A refusal is **named** when it carries its Action. INFERRED: neither read nor run.

## 1. Rules beyond the note

| A start that asked is | It ends | It begins | Only planned | Device lost |
|---|---|---|---|---|
| received | `refused` | – | `planned` | stays (rule 1) |
| booked | `not_started` | `started` | – | `uncertain` |
| in doubt | `uncertain` | `started` | – | `uncertain` |
| answered, or did not ask | nothing | nothing | nothing | nothing |

1. **A loss takes what is booked or in doubt** and answers it after `DEVICE_LOST` (`U/core.rs:1355`). A start only received stays with the thread that books it, whose section finds the loss and refuses it by name. Never booked, its `refused` may stand on either side of `DEVICE_LOST`: the Mock refuses in the losing step, before the Kernel tells the loss (`M/src/lib.rs:3951`).
2. **A refusal and its answer leave the section together,** and one function sends both, the refusal first. What has left belongs to its thread: told once, by name, with its own answer, even after `DEVICE_LOST`. What the loss took gets no refusal event later, only a row in the Manifest. At receipt the refusal goes out at its exit, the answer by rule 4.
3. **No refusal follows an answer** but `planned`; it becomes a row (after a loss, rule 2). Rules 2 and 3 hold for starts that asked; for the others tests pin today's event (`T/b2.rs:615`).
4. **An end without a refusal is answered in one place for each lane, never where it happens** (decided 2026-12-28, after MockRadio missed an exit twice).
   - Receive: uhd-rx, in the section that picks its next segment (`U/rx.rs:446`), for each booked start with no planned segment at or after its cursor; so a start that a `Stop` only moves (RM-25) stays.
   - Transmit: a booking that asked carries a mark in `Held` itself (a `Stop` drops its settings at receipt, `U/tx.rs:113`), whose drop, wherever the booking goes, notes the Action and takes no Provider lock. The owner reads the notes in the section where it finds its list empty (`U/tx.rs:412`, `U/replay/tx.rs:418`) and ends those still unanswered: `uncertain` if in doubt, else `not_started`.
   - Receipt: uhd-control, after each Action that asked: `refused` if it is still only received.
   - The answers follow the section.
5. **Only a `Stop`, a loss or the burst's own late policy ends a booked start without a refusal,** asked or not. Beyond §4's list two places need a named one: `Tx::abandon` (`U/tx.rs:1351`) for an open booking of which nothing was sent, with no `Stop` queued, unless its send or a cancelled switch refused it already (`open.first` does not tell); and Replay's `drop_late` for a repeat that was to move and cannot (`U/replay/tx.rs:889`, `:899`, and `:896` for `SendAsap`). `U/tx.rs:710`, on §4's list, can never refuse (`R/src/staging.rs:1327`). An unsent booking joined to a burst whose timeline expires (`U/tx.rs:1154`) goes back to the held ones (`TxBook::untake`) and is judged alone.
6. **A booking's own first send decides, by the `Carried`** that `TxBook::complete` now returns with "this was its first" (`R/src/staging.rs:1290`, today a local), also when it joins an open device burst, even with one sample (run; that sample is still the held tail, so a loss before the close may follow `started`): `Sent` → `started`; `Unissued`, nothing taken or the held tail before it failed → named refusal, `not_started`; `Unknown` → named refusal, `uncertain`. `complete_send` (`U/tx.rs:951`) decides, its caller sends. An error that is the loss leaves the start in doubt: the loss answers. Later failures stay nameless.
7. **A refused restart** (`U/rx.rs:650`, `:684`): named refusal of kind `command` (RM-11), `not_started`. The stream stays on and is lost after 1 s.
8. **An arm that cannot answer yet refuses the question,** as today; until 3c so does `book_burst` on a Replay stream. RM-44 says so of every radio Provider; both conform from 3c on.

## 2. Sub-steps

Each is green and reviewed alone. The existing tests, but for those listed, are the fixed expectation of a start that does not ask (J5).

**2b. The state,** used by no Provider yet: a new file in `R/src/`, the parameter's reader, the kind, the payload and its schema.

**2c. MockRadio** (`M/src/lib.rs`) answers, also as a Replay radio.
- `started` is told at the first root tick after the first sample, not at the opening (`:1645`), where a `Stop` can still take everything back, nor a block later (`:3127`).
- Named refusals, asked or not: a start that reaches a lost radio or a failed stage (today a row, `:1454`), a burst whose clock ended (`:1842`).
- After a loss it takes one more step at the same instant and answers there: the Kernel emits `DEVICE_LOST` only after the step that fails (`:3301`).

**2d. The on-time mark on a `send`,** both Providers at once. `is_on_time` (`R/src/staging.rs:2482`) takes (repeat, `SendAsapAndFlag`) and (no repeat, `DropAndFlag`), nothing else.
- A late one: named refusal, no `TIME_ERROR`, at receipt (`M/src/lib.rs:2879`, `U/control.rs:797`) and dispatch (`U/tx.rs:1566`).
- Texts: "the transmission" for "the repeat" (`R/src/staging.rs:2496`), "one mark" for "one mark of a repeat" (`U/control.rs:691`).

**3a. UHD receive, the loss, the 1 s.**
- Receive starts answer, on Replay always `planned`, for they carry `samples`.
- The loop's branch for a lost device (`U/control.rs:407-411`) goes; `book` looks at `lost_at` in its own sections: new for starts at `:572`, `:663`, `:738` (named refusal, "the device is lost"), as today for updates (`:463`) and `Stop`s (`:501`, `:542`). What nobody serves (`:493`, `:553`, `:594`) is refused by name after a loss too.
- The 1 s runs in a field of its own, from the first result without a usable sample, of any kind, at or after the segment's origin, to a usable block (also one that a full link discards) or a new segment, and is looked at after each result. The other conditions of `U/rx.rs:705`, the quiet end (`:704`) and the loss's text and device stay.
- Rule 4's receive sweep. `refuse_segment` (`U/rx.rs:532`) takes its Action out in its section, but not for an error that is the loss (the loss answers) or an abandoned LO wait (nothing is refused).
- A bug of today: a start that a `Stop` moved (RM-25) during its LO wait is lost without a word (`Streams::abandoned`, `U/core.rs:869`, sees another origin; `U/rx.rs:536` refuses it in the line). It begins at its new origin.

**3b. UHD host transmit.**
- Rule 6. The refusals at `U/tx.rs:440, 804, 887, 1107, 1584` get their Action, `:887` and `:1103` only if the burst has not begun; `:804` is told after `complete_send` (`:809`), not before; and so does a cancelled switch (`:1372`, same text): `TxBook::abandon` (`R/src/staging.rs:1456`) returns the Actions, not a count.
- Rule 4's mark and sweep (Replay: 3c), rule 5's expiry. No answer in `stop_now` or where the policy drops (`U/tx.rs:1570`, `:1576`).

**3c. UHD Replay transmit** (`U/replay/tx.rs`).
- `started` after both rounds of plays (`:1087`); in doubt from `begin_settle` (`:1323`), reached only after a port took a play, until `finish_settle` (`:1502`) tells the refusal. Rule 4's sweep.
- A user's `Stop` that a port does not confirm: `COMMAND_REJECTED` of kind `stop`, once for a stream, no Action, its own text. It goes by the halt's `CancelReason::Stop`, for `Cause::Stop` is `Provider::stop`'s too (`:487`, `:1212`); a `Stop` read while another cause settles (`:489`) counts. A `Stop` read later, on a port that an earlier settle left unconfirmed, is told the same. Other causes tell their own end.

**4. The client** (`python/ezsdr/session.py`), reviewed as 4a (waits, `send`, `stop`, `connect`, values) and 4b (`aligned`, passed instants), landed together.

**5. Texts:** §12's list, RM-21 and RM-25 as §11 words them. Checks: `python/tests/test_examples.py`; `bench_8c3.py onset` with and without `--host` on MockRadio, its `profile` replaced (45 samples, class `ok`; run).

| Step | Specs | Existing tests that change | Rows whose meaning changes |
|---|---|---|---|
| 2b | RM-10, 11, 12, 13, 20, 22, new RM-44 | `R/tests/radio_model.rs:71, 97, 172, 630` | – |
| 2c | MR-16, 17, 20, 25, 28, 29, 44 | `mr_28_a_refusal_naming_…` (`M/src/lib.rs:4111`) | N128-44b |
| 2d | RM-12, 13, 14, MR-16, UR-21 | texts: `U/control.rs:1415, 2009`, `U/tx.rs:8315-8327`, `M/tests/mock_radio.rs:1742`, one in Python; one more case, finite with `DropAndFlag`, taken: `M/tests/mock_radio.rs:1706`, `U/control.rs:2011` | LR02 |
| 3a | UR-14, 17, 26, 29 | `U/control.rs:1165, 1207, 1268`, `U/rx.rs:7317, 7338` | I145-23, A11-16: deleted |
| 3b | UR-14, 21, 22, 26, RM-11 | `R/tests/staging.rs:3333, 3342`; `C7_FAILED` (`T/e2b.rs:1057`); a cancelled switch: `U/tx.rs:8089`, `T/e2a.rs:403, 429` | E2A3-12 |
| 3c | UR-28b, 39, KL-58 d | none (INFERRED) | – |
| 4 | EA-16, 16b, 16c, 16d, 16f, 16h, 17, 17i, 18, 19, new EA-16i, EA-17j | 36 in Python | LR16 |

A test that meets a new refusal takes it out by its Action first and keeps every other assertion. No step passes 1,500 lines (INFERRED).

## 3. The judge and the random lanes

2b has no random test, but `rm_44_every_state_by_every_word`: each state by each word, asked and unasked, and one loss over several Actions.

**Judge:** one module, which every rig includes by `#[path]` as `R/tests/generator/mod.rs`. It reads events only.
- **J1** Each start that asked has one answer, the expected one. No other start has one.
- **J2** Each Action, asked or not, has at most one refusal; it comes before the answer, and no refusal after an answer but `planned`; `DEVICE_LOST` comes before the `uncertain` of a loss. The order of different Actions is not judged.
- **J4** `not_started` without a refusal only for a start that a `Stop` reached or its own policy dropped.

An Action's own facts in the script give its expected outcome, the first that holds: refused or dropped at receipt → `refused`; `samples`, or nothing reads the stream → `planned` (`at` its segment's origin, or none); its first hand-over was taken (Mock: opened; receive: a usable block; Replay: both rounds) → `started`; that hand-over failed, a play was refused after a port took one, or the loss found it booked (also one whose `Stop` was not yet swept) → `uncertain`; else `not_started`.

Each rig adds:
- **J3** `started` and its `at` against its own record (Mock: its `bursts` and `segments` rows). Exempt: the joined one-sample burst of rule 6, and a burst opened in a `Stop`'s in-flight window that a loss then rolls back (`M/src/lib.rs:1556`).
- **J6** In unit rigs the map is empty at each script's end, and after a drain whenever no booked start is still to begin; not after `Provider::stop`. **J7** Their default event sink calls `assert_line_free` (`U/test_support.rs:574`), whatever the route.

| Step | Lane | Rig | A counter at zero fails |
|---|---|---|---|
| 2c | `rm_44_random_starts_on_mock_radio` | a Session Run as `crates/ezsdr-acceptance/tests/refused_setting.rs:81`, `sim.faults`, a Policy that goes on; the test never steps the Provider | each outcome; a move; a switch on each side of the loss |
| 3a | `rm_44_random_receive_starts_on_uhd` | `Control::book` as `U/control/differential.rs:192`, with real IDs and parameters, real uhd-rx turns, a link that keeps the blocks and a fault that refuses a receive configure | refused at receipt, by a configure, after a loss; moved; planned; taken by the loss |
| 3b | `rm_44_random_starts_on_uhd_tx` | `control_rig` (`T/e2b.rs:103`) | each word of rule 6; a join; a cancelled switch; a failed reopen; a start after a loss; a `Stop`, a loss at a pause |
| 3c | `rm_44_random_starts_on_replay` | `Own` (`U/replay/owner_tests.rs:40`) | a play refused in each round; a move; a late acknowledgement; a loss while settling |
| 3c | `rm_44_one_script_on_both_radios` | `Started` (`crates/ezsdr-acceptance/tests/parity.rs:906`), each from its own T0 | (no loss: the Mock's rig has no Kernel; compares outcome and order for each Action; no switch before its repeat's `started`, which only the Mock takes) |

## 4. Directed tests

M = MockRadio, in 2c, and M* in a Kernel Run. U = UHD: receive in 3a, transmit in 3b. A row names any other step. Each refusal here is named. Verdicts come from the events in order and J3's records, never from wall time. A pause is a `Core::probe` (`U/core.rs:1091`), and a test fails if its pause was not reached. Two are new: `answer_unsent`, before every send of an answer, with or without a refusal, and `loss_untold`, between `:1350` and `:1355`.

| # | Sequence → expected | Test | Catches |
|---|---|---|---|
| 1 | the question `true`, `false`, absent, `1`, `"true"` → asks, not, not, refused without an answer, same; on a Replay stream in 3b → refused; `false` beside the mark, beside `samples` → taken, no answer | `rm_44_the_question_is_a_bool` 2b, M, U | a mere look for the key |
| 2 | each reason of both arms, with wrong targets and a failed stage (M) → refusal, `refused` | `rm_44_every_refusal_is_answered` M, U | an early return without an answer |
| 3 | idle stream; `repeat` behind a booked `send`; `switch`, 40 ms period; LO locks after 40 ms (U); 1 kS/s (M) → `started` at the first sample's instant | `rm_44_started_at_the_first_sample` M, U | a plan told as a fact; the block's end |
| 4 | `Stop` while unread, held, configuring, waiting for the LO, open and unsent, at the origin, before the first block → `not_started`, nothing sent | `rm_44_a_stop_before_the_first_sample` M, U | no answer, or two |
| 5 | `Stop` during a configure, then refused → refusal, `not_started`, both ways | `rm_44_a_stop_and_a_refused_configure` U | the answer first |
| 6 | a `Stop` moves a booked start earlier, also while its LO settles (U); an underflow moves a switch (U) → `started`, once, at the new instant | `rm_44_a_moved_start_answers_once` M, U | `not_started`, and it begins |
| 7 | marked `send` on time → sent whole; late at receipt, at dispatch (U) → refusal, no `TIME_ERROR`, nothing sent; asked (U: 3b): then `refused`, `not_started` | `rm_14_a_late_send_with_the_mark_is_refused` 2d | a silent drop |
| 8 | the mark under its old name, with a second key, on an untimed `send` → refused | `rm_13_the_mark_stands_alone` 2d | an alias |
| 9 | an unmarked late `send` → `TIME_ERROR`, then the answers of 7, no refusal | `rm_44_a_burst_its_policy_drops` M, U | no answer |
| 10 | first send taken whole, in part → `started`; not at all → refusal, `not_started`; fails → refusal, `uncertain`; its error is the loss → `DEVICE_LOST`, `uncertain`; a later send fails → a nameless refusal, no second answer; a repeat resumes → no second answer | `rm_44_the_first_send_decides` U | `not_started` for samples that may be out |
| 11 | B, a burst or a switch, joins A: goes out → `started`, also with one sample; A's tail fails, is short, stalls → B: refusal, `not_started`; B's own send fails → `uncertain` | `rm_44_a_joined_burst_answers_for_itself` U | A's first send taken for B's |
| 12 | each line of 3b's list: 440 as in `T/n75.rs:380`, 1103 and 1107 as in `U/tx.rs:2096`, 1372 as in the switch tests, 1584 by a swapped clock (`T/i153.rs:12`; run), the others by a failed send; rule 5's unsent booking → refusal, its answer; a joined one behind an expiry → as one still held | `rm_44_bookings_that_end_with_another` U | an end that is only a note |
| 13 | loss with a receive start, a burst and a switch open, the Run goes on → `DEVICE_LOST`, `uncertain` for each at the loss's instant, nothing later | `rm_44_a_loss_answers_every_open_start` M*, U | the answer first, twice, or never |
| 14 | a Spec Run whose schedule has a start in the losing step, and one after it → refusal, `refused`, the first before `DEVICE_LOST` | `mr_20_a_start_in_and_after_the_losing_step` M* | a silent row |
| 15 | loss 1 µs before a switch's boundary, at it, 1 µs after (`M/tests/mock_radio.rs:2537`) → `uncertain`, `uncertain`, `started` | `mr_20_a_switch_at_the_loss` M* | any loss excusing `uncertain` |
| 16 | (a) loss at `answer_unsent` of a receipt, `refuse_segment` (3a), `configure_turn`, `reopen_streamer`, `dispatch_start`, `send` at `:804` and `:887` (3b), `apply_values`, `refuse_upload_in` (3c) → after `DEVICE_LOST` the refusal and its own answer, once; of a receipt: refusal, `DEVICE_LOST`, `refused`. (b) a cancellation, a refused configure at `loss_untold` → no answer yet, no refusal event later. (c) loss before `complete_send` settles → `uncertain`; at `answer_unsent` of a `started` (transmit 3b, receive 3a, Replay 3c) and of a sweep's `not_started` (3a, 3b, 3c) → `DEVICE_LOST`, that one answer, no `uncertain`. (d) loss just before the booking section (`on_next_lock`) → refusal, `refused`, nothing booked | `ur_26_a_start_and_a_loss_in_every_order` 3a, 3b, 3c | two answers; an answer that overtakes |
| 17 | each kind of result without a usable sample (`U/rx.rs:580`), and mixed, every 100 ms → lost at the first past 1 s; one clock at exactly 1 s, the other past it → not yet, a tick later lost. Not lost: a future origin, a passed cut, `Stop` and restart at 0.9 s, a successor's stale reports, a block with a usable end, blocks a full link discards, a host that slept 2 s, also over a future origin or a stale report before it, then one unusable result | `ur_29_a_second_without_a_usable_sample` U | waits for ever; a healthy stream lost |
| 18 | `samples`, also behind a finite segment and on receive Replay → `planned` at once, `at` the segment's origin; nothing reads, no channel → no `at`; a later refusal → no answer; a full `block` link discards the first block → `started` | `rm_44_planned_and_discarded_starts` M, U | the booking's instant for the origin |
| 19 | configure refused, a start, `Stop`, a start → two refusals, then `started`; a refused restart → rule 7 | `rm_44_after_a_refused_receive_start` U | a wait on a stopped line |
| 20 | two ports, each play refused in turn, a pause after each (`replay_call_checked`) and before `finish_settle` (`on_next_lock`) → first play: `not_started`; else `uncertain` at the settle's end; a loss in the pause → after `DEVICE_LOST` | `rm_44_a_partly_issued_repeat` 3c | `not_started` with a port playing |
| 21 | late and moved → `TIME_ERROR`, `started` (marked: whole periods on); cannot move, move refused, lateness unknown, upload failed, port unusable, values refused → refusal, `not_started`; own policy → `TIME_ERROR`, `not_started`; `Stop` before the issue → `not_started`; 4 ms before an issued start → `started`, then silence in the fake's resolved output (`U/../fake_replay.rs:1378`) | `rm_44_replay_ends` 3c | one outcome for every "late" |
| 22 | a port never confirms a user's `Stop`, also one read while another cause settles or after that failed → one refusal of kind `stop`, nameless; `Provider::stop`, each other `Cause`, a port unusable by its upload → none | `ur_39_an_unconfirmed_stop_is_told` 3c | silence; a false one |
| 23 | `submit` over the protocol on the fake USRP, taken and refused → the reply has the IDs and at most refusals already sent, the history the refusal, then the answer | `ea_11_a_start_is_answered_over_the_protocol` 3b (rig `crates/ezsdr-server/tests/protocol.rs:1830`) | a wrong order |
| 24 | payload members, absent `at`, unknown field; source, route, time, severity, reaction, `at` rounded up | `rm_44_the_answer_s_form` 2b, M, U | an answer cut by the event bound |
| 25 | a booking the test drops from `held` → `not_started` at the next empty list, once; one in the owner's hand at a pause, a segment in uhd-rx's → no answer | `rm_44_a_start_that_nothing_holds_is_answered` 3a, 3b, 3c | an exit nobody thought of; a live start ended |

## 5. Mutation rows

UHD's receipts: no `refused` after the arm. MockRadio: one for each exit between asking and booking that bypasses its arm's refusing function, and one for that function; one for each entry of section 4's last column; and:

- 2b: a second word answers; a loss takes received starts. 2d: the mark with each other policy.
- 3a: an answer under the lock; the Action leaves the map at the send, not in the section; no look at `U/control.rs:572`, `:663`, `:738`; each condition of the 1 s, its start, its end; no sweep; a sweep with a segment in hand; without the cursor; a moved start refused.
- 3b: each line of the list nameless; `accepted > 0` for `Carried`; the sender answers a loss; the question taken on Replay; no mark; no sweep; its answer under the lock; no `untake`.
- 3c: `started` after the first round; each refusal of 21; no sweep; no doubt at `begin_settle`; a `Stop` forgotten while another cause settles.

## 6. Hardware

| Assumption | Status |
|---|---|
| what a first send takes is played at its time (`started`) | INFERRED; not so once, behind too short a gap (`plan/phase7/bench-results.md:567`; cured, `:745`) |
| after an overflow a usable block comes within 1 s | measured once, 456 ms at 10 MS/s (`:258`); under repeated errors INFERRED |
| a repeat is silent 11.05 ms after the reply to its `Stop` | INFERRED: 10.3 to 11.4 ms after the *submission* (`:575-579`) |
| the LO locks within 100 ms (UR-42); 1 ms after a milestone is enough on a loaded host | INFERRED |

**Tests to check** in `crates/ezsdr-radio-uhd/tests/hardware.rs` (none asks). No false loss: 135, 1240, 2716, 4177, 4210. Still a loss: 255, 274, 291. Receive `Stop` and restart: 514, 2110, 2207, 3497 (counts named refusals). Transmit `Stop`: 705, 4591, 4657.

**Next bench session,** the client's first on the UHD Module (attenuator confirmed): §16's list; for 20 `Stop`s the ticks of submission, reply, acceptance and the last sample heard (pass: ≤ 11.05 ms from the reply); `at` against the first sample heard; `hw_b5_overflow`; uhd-tx's time for an answer at 200 MS/s.

## 7. For the implementer

**Yours:** private names and structures, helpers, fake faults, more cases. Add a row here for each state or path you add.

**Not yours:** names on the wire, outcomes and their order, section 1, the lock rules (UR-25), note 44's numbers. No change in Kernel or server, no new thread, timer, polling, dependency or environment switch. If one does not work, stop and report.

**The prototype breaks section 1** (its queue of answers, `lost()`, `complete_send`): do not copy it. Run a new test with threads 20 times.

**Added in 3b.** A switch that is the open booking and was refused by its own first send is also cancelled by that send's abandon: it gets the cancellation's note, no second refusal (`mt3d::rm_11_a_switch_that_stalls_over_a_paused_repeat_leaves_the_repeat_s_own_end_to_be_told`). A paused repeat that had started ends a failed reopen by its note (`rm_44_a_begun_repeat_of_a_failed_reopen_is_a_note`).
