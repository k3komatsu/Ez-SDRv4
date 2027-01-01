# #168 design review (2027-01-01): Fable, Astra and Neon, all FAIL; the mechanism stands

| # | From | Finding | Decision |
|---|---|---|---|
| 1 | Astra, Neon | the cancelled item's own origin can move earlier (bounded `a` refused, `stop(b)`, plain `stop()`), so a new start can take `b`'s very instant and uhd-rx mistakes it for `b` | accept: pin the cancelled item too; the interleaving as a test with distinct gains, both answers asserted |
| 2 | Astra | Replay: a cancel between configure and the bound's lookup gives a record of 0 bytes, refused by UR-2c | accept: revalidate `(by, origin)` under the lock that reads the bound, idle if gone; injected test |
| 3 | Astra | the low-rate Replay cases are skipped in the prototype (#181) | accept: fix #181 first, as sub-step 0 of this step, both Providers checked; remove the skip |
| 4 | Astra, Neon, Fable | the start entry's Session check fails open on a copy, a plain dict and `Rejected.entry` | accept: an entry without its Run is refused (T4 says to pass what start() returned); `Rejected.entry` of a start carries its Run; `ns` is checked |
| 5 | Astra, Neon, Fable | `cancel`: ownership after idempotence; AttributeError on a start entry | accept: type, Session, output, then idempotence; the text names `stop(b)` for a start entry |
| 6 | Neon | Mock: a start on an unlinked stream is not in `actions`; a planning error ends the Run instead of a refusal | accept both, with parity tests |
| 7 | Fable, Astra, Neon | an untimed start waits silently behind a cancelled instant | accept, with the owner (asked 2027-01-01): a warning that names the instant and the cause |
| 8 | all | the hardware premise of 4.5 row 2; the fallback | do not build it before the bench (all three). Say "not measured" in UR-26 and KL-75; bench row 13(i) blocks the release (handoff). Correct 4.5: a fallback must hold only the stream command, after configure and the LO wait, and a Replay gap leaves little room. With the owner (asked) |
| 9 | Fable, Astra, Neon | wording: RM-46 "no later Stop moves it"; KL-75 "the instant b would have begun"; T1 "reached its scheduled end"; the unknown id; EA-16d and EA-17k rows; `ran_out` a `shortcut:` comment | accept |
| 10 | Fable | rows 5, 9, 10 have no test | accept: failing-first in the test plan |

## Owner (2027-01-01), on rows 7 and 8: ok to both
- Row 8: build without the fallback; measure on the first bench day (row 13(i), receive only); repair before the release if it fails. v4.0 is not released before that row has passed (to be written in handoff.md).
- Row 7: a start that waits because of a cancelled start's instant warns, naming the instant and the cause; no warning otherwise.

# Test-plan review (Astra medium, Neon): both FAIL

| # | From | Finding | Decision |
|---|---|---|---|
| P1 | both | `stop(b)` waits for its answer until tick 2^62 | accept: read the events delivered since the submit, as `_cancel` does; no wait. Exactly one answer, else an `Error` that says the stop was sent and its answer is missing. Tests: none, another's, two, the Run ending in the submit |
| P2 | both | T7 is told before a start the radio then refuses | accept, and the other way round: tell it only once the start has been taken, before the wait. A start made with `Session.submit` is not counted; the docstring need not say so, EA-16's text does |
| P3 | Astra | S168-12 survives 2.13 | accept: a finite start left to expire on the unlinked stream, stopped before and after the prune |
| P4 | Neon | S168-16 survives 2.8 | accept: one more stop after `c` ended |
| P5 | both | #181's refusal by the device is covered on UHD only; the 5 ms delay at high rates is not written down | accept: a refusal case in the Mock if it can refuse at all there (say so if it cannot), origins against a calculated deadline, unchanged origins behind short records; the delay in RM-25's Changes row and the brief |
| P6 | Astra | `expected.ends_with(plan)` accepts an empty plan; a missing target is excused without proof of pruning | accept: the model tracks the handed-off prefix; exact equality |
| P7 | both | RM-44 does not define `planned` for a stop | accept: a sentence in RM-44 and its table. A running `b` keeps its instant in the answer (Neon's `at: None` is not taken: the instant is true, and Python compares it with now) |
| P8 | both | lost radio and Run end with a stop that asks; two channels on Replay; two host streams; a running start without `samples` in parity; `cancel` of a refused request and through `Output` | accept |
| P9 | both | a planning error inside `stop_start` has no test | accept: one overflow or injected case per Provider, or in the shared line if only that can be reached; say which |
| P10 | Neon | rows of sub-step 1 need tests of sub-step 2 | no change: #181 lands by itself, sub-steps 1 to 3 land as one commit and the rows run once before it. The sequence of 2.2 goes into 1.1 too |
| P11 | Neon | the Replay model runs at 1 MS/s only | accept: seeds at 98 kS/s |

# Plan re-check (the one allowed): Opus PASS with 3 minors, Neon FAIL with 2 majors, both in tests. No further re-check; into the implementation, failing first

| # | From | Finding | Decision |
|---|---|---|---|
| R1 | both | `rm_46_random_lines`: the handed-off prefix comes from `Line::prune`, the code under test | accept: compare with the model's `handed(now)` after every prune, and excuse a missing target by the model's prefix only |
| R2 | Opus | `EzsdrWarning`'s docstring does not say what a promoted KL-75 warning leaves | accept: the start is booked and its values stay; its entry is not returned, so a plain `stop()` ends it |
| R3 | Neon | a planning error is reachable in both Providers at `now = i64::MAX - 1` and a rate below one sample per tick | accept if the rig can be set there: one test per Provider asserting a refusal and a Run that goes on. If a rig cannot, say why with evidence |

# Code review (Opus, Neon): both FAIL, no wrong behaviour in production code

| # | From | Finding | Decision |
|---|---|---|---|
| C1 | Opus | S168-15 survives its test: no case where the stopped start holds back another stream's finished record | done: two cases in `rm_46_a_stopped_record_in_front_of_another_streams_is_alike`; shown failing by hand without the line |
| C2 | Opus | `stop(b)` does not end the "on" state a refused start without `samples` leaves | the docstring says a plain `stop()` does |
| C3 | Neon | the docstring of `EzsdrWarning` says a plain `stop()` ends the start a promoted KL-75 warning left; before it begins it does not (KL-66) | text corrected. No entry on the warning: a new attribute for a rare setting |
| C4 | Neon | EA-16 says a copy is refused; `copy.deepcopy(b)` is taken, and so is the entry of a start the radio refused | text corrected |
| C5 | Neon | `PACING` leaks to later tests of one thread | done: `replace` |
| C6 | Neon | at `now = i64::MAX - 1` on a stream without a link the Mock refuses and the UHD Module does not | declined: 292 years into a Run at 1 GHz; the Mock is the stricter one |

# Independent code review (Astra): FAIL; fix re-check of C1 to C5 (Neon): PASS, two wordings

| # | From | Finding | Decision |
|---|---|---|---|
| A1 | Astra | UHD: `abandoned()` takes any later `Stop` for the end of what is being configured, so `stop(b)` abandons `a`, still waiting for its LO behind its own bound, and `a` is refused in silence | accepted and fixed: another start was touched. `Kind::StopStart(seq)` names the start, and `abandoned` counts it only for that one; `rm_46_*` tests for host and Replay failed before. A plain `Stop` keeps what it does. No other place reads a `Stop` that way |
| A2 | Astra | a stream without a link: the Mock keeps an open start's state and refuses the next, the UHD Module has no line and accepts | older than this change and not of it: its own issue |
| A3 | Astra | `stop(None)` stops what runs; editing the entry's `dispatched` redirects it | the first accepted (a sentinel; `None` is an `Error`). The second declined: a script that edits the record it was given |
| A4 | Astra | a `planned` beside a `refused` answer passes; a cancel without an answer returns `None` | the first accepted: every answer counts, and the error names them. The second declined: the Sink answers inside the `submit` (HD-11), and the path is the timeout's, unchanged |
| A5 | Astra | "its samples were received" promises too much; KL-75's figures are an X3xx's | accepted |
| A6 | Neon | the stream stays on only behind a start that was booked and could not begin | accepted, in the docstring and EA-16 |

Re-check of A1 to A6 (Neon): PASS; two minor findings taken (KL-75 says "one receive call", the model in `timeline.rs` cuts at a `StopStart` too). Mutation rows of this change: 41 of 41 killed before A1's fix; S168-35 and all others in the landing gate.
