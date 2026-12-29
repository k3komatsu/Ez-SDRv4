# Test plan of note 44: what to do with the two reviews (orchestrator, 2026-12-28)

Reviews: tp-astra.md (A), tp-neon.md (N), both FAIL. All majors are accepted except where this file says otherwise. Check each cited line yourself before you write it into the plan.

**Order of steps**
1. 2d on UHD is tested without the question; the asked variants and the order mutants come in 3b (A-M1, N-M1).
2. In 3b `book_burst` still refuses the question on a Replay stream, with a test; 3c removes that (N-M3).
3. Combined receive/transmit loss tests are split by the first step that supports each arm (A-M1).
4. `is_on_time` accepts (repeat, SendAsapAndFlag) and (not repeat, DropAndFlag), nothing else; the finite SendAsapAndFlag case stays refused in both existing tests (N-M2). An old-spelling and a mixed-key rejection test go in 2d (A-m1).

**Order at a loss**
5. `complete_send` decides, never emits; the caller emits after the refusal or after DEVICE_LOST. Directed tests: first send returns lost; the predecessor's held tail fails, is short, stalls (the joined start is refused and `not_started`, not `uncertain`); a joined burst or switch that succeeds answers although the device burst had begun (A-M7, N-M5).
6. Rule 3 gets the missing sentence: a refusal that left the section with its Action belongs to the thread that holds it, and is told once, by name, with its own answer, even after DEVICE_LOST; an Action the loss took gets no refusal event later, only a row (A-M5).
7. The gap between release and emission needs its own test-only pause point (extend the existing `probe`, no second mechanism). Force the four orders of A-M5, and the post-lock sites of N-11 (configure_turn, reopen_streamer, dispatch_start, Replay apply_values and refuse_upload_in). `assert_line_free` goes into the test event sink, so that every route is covered (A-M3).
8. Mock: tests 11 and 12 run in a real stepped Kernel Run with a Policy that continues; nobody steps the Provider by hand. A start that is refused in the losing step itself: `refused` may come before DEVICE_LOST, for it was never booked. Say so in rule 1 and pin it. I do NOT take N-M4's deferral: it changes order for no reader's benefit. If you find a reader it hurts, stop and tell me.

**Judge and model**
9. Shared by all rigs: pure event invariants only (J1, J2, J4, per-Action order). Expected outcome per Action ID, computed from the facts of the script (which stop reached it, which failure hit it), not "some loss occurred". Samples are checked by each rig against its own record; amplitude is no universal identity. J6: the map is empty at every idle point and at the end of each script, after a drain; drop the per-lock tracking. J5 stays, but the fixed expectation is the existing tests, unchanged (A-M3, N-6).
10. 2b: replace the 2,000 random sequences by the exhaustive table (every state by every operation, asked and unasked) and one loss over several Actions (N-6). The random work moves to the Provider lanes, where the interleavings are. Each lane has counters for the transitions it must reach and fails if one is zero.
11. 3a: the timeline differential stays as it is. A new, small random lane drives real `Control::book` with real Action IDs and metadata, refused ones too, and `device_lost` (A-M4, N-M6). 3b likewise must pass through the loop that refuses after a loss.
12. Exempt from "started has samples": a burst handed over inside a Stop's in-flight window and rolled back by a loss on the Mock (N-m3). The Mock answers in `open_held`; check at 1 kS/s.

**Directed tests**
13. Test 2 names its cases: wrong target for both arms, `user_code_failed`, a non-Bool question; and per Provider the question `false` beside each other parameter (N-M8). Test 14 asserts `planned.at` = the segment's origin, also for a queued finite start and receive Replay.
14. Test 13 takes A-M6 and N-M6 lists: future origin, planned cut passed, stop and restart, successor with stale reports, blocks discarded by a full link are usable, mixed result classes, each clock at its strict boundary. The quiet end of a segment keeps its own timer.
15. `finish_locked`: `not_started` is held back only if the same start is still in the plan at another origin (N-m4).
16. Replay late outcomes split as in A-M8; silence is read from the fake's resolved output.
17. An unconfirmed `Stop`: one refusal of kind `stop` when a user's Stop was waiting for it, none for the other causes, which already tell theirs. Check that claim for each cause (N-m5).
18. Client: a scripted peer for the reply and event orders MockRadio cannot make (A-M9, N-M7), sdr.now to the microsecond where g > 3, radio-wide stop with two rates in both orders, a block whose near start fails under a far one, a promoted warning after a booking keeps the values, the four refused calls in a block, `wait` inside and outside a block. Table-driven: few tests, many rows.
19. Server test: assert the reply's subset and the order of the event history, not that an event came after the reply (A-m2). Parity compares per-Action order only (A-m3).

**Specs and lists**
20. Spec edits as A-M12 and N-m2 list them, in the step that makes them true. RM-44 says a Provider that cannot answer refuses the question; full conformance is due at 3c.
21. Do not list anchors: `impact_rows.py` finds them. Keep only rows whose MEANING changes: I145-23, LR02, LR16, and any other you find. Move E1-U10 to 3b; correct the mr_28 path; add `C7_FAILED` (T/e2b.rs:1057).
22. The 27 Python tests: a list of names with step, new expectation, what is kept, in a second file `44-python-tests.md`.
23. Step 5 runs the examples and names a check for `bench_8c3.py`.

Size: the plan stays at most 20 KB; cut prose, use tables. Minors not named here: take them if cheap, else one line why not.

## The re-check (Opus and Neon, 2026-12-28)

Both FAIL on the plan's text, not on the design; every major is accepted and written into the plan. No further review of the plan. What the implementers must also know:

- 2c: the Mock schedules its extra step itself, before it returns the loss.
- 3a: `U/control.rs:585`: `streams.book` is false both for a stream that nothing reads (`planned`, no `at`) and for an overflow of the timeline (`refused`); tell them apart. The early return at `U/rx.rs:650` must not skip the 1 s check. `loss_untold` lies under the device gate: its hook opens and starts nothing.
- 3b: `reopen_streamer` (`U/tx.rs:1107`) and `:413-440` take the Action from the map in the section that takes the booking.
- 3b, accepted exception: a joined burst of one sample is told `started` when it is joined, while its sample is still the held tail. A loss before the close can follow. One directed case; RM-44 says so.
- 3c: a later `Stop` is told only for a port left unclear by a stop (`Why::Stop`), not by its upload (`Why::Upload`).
- 4: `test_ea_16i_a_block_waits` gets a block with only `rx.start(samples=n)` and `rx.request(n)`: it ends at `at` minus the command lead.
- E1-U10 keeps its meaning; only its anchor may move.
