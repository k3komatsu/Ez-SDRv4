# Sub-step 3a (UHD receive, the loss, the 1 s rule): decisions on its reviews

2026-12-28, Opus FAIL (1 major, 6 minors), Neon FAIL (3 majors, 4 minors). The order of answers held in Opus's 273 runs with a loss or a `Stop` before every taking of the streams lock.

| # | Finding | Decision |
|---|---|---|
| 1 | After a refused restart a second `LateCommand` restarts again: refused twice, or a start answered `not_started` that then delivers (both) | Accepted, by rule 7 as written: a refused restart is the segment's last. The stream records it; a later `LateCommand` of that segment gives no command and no event, only a row. It ends by a `Stop`, its bound, or the loss after 1 s |
| 2 | A `Stop` booked while `rx_recv` runs over the end of the second is not seen: a false loss (Neon) | Accepted: past both 1 s conditions, and only then, the intent is read again as `follow` does it, and the loss needs no cut that has passed |
| 3 | The rebase merged two mutation rows into one (Neon) | Fixed (`ca4348bd`). `rules.py` refuses a row with a key twice, with a case in its self-test |
| 4 | A start that did not ask is named in a refusal after it has delivered (Opus m1) | Accepted: after a delivered block a refused restart is told as before 3a, nameless, kind `start`; for one that asked it is a row |
| 5 | A receive `Stop` after the loss still releases readouts (Opus m2) | Accepted: `release` goes under the look at `lost_at` |
| 6 | The moved start is lost on receive Replay too (Neon m4) | Accepted if a test reproduces it; the same `moved` in both |
| 7 | `device_gate` is held while the loss is told (Neon m1) | No: as `DEVICE_LOST` before it; no callback enters the Provider |
| 8 | UR-29 still says that Actions are dropped (Neon m2); two wrong test names (Opus m6) | Accepted |
| 9 | The transmit cases of test 16 (d) run at instant 0, where another refusal hides the look at the loss (Neon m3) | Accepted: at 10 ms, and nothing is booked |
| 10 | No test asks on a second stream (Opus m3); no row for the cursor of a moved start (m4) | Accepted |
| 11 | The lane has losses only between steps (Opus m5) | Accepted in part: Opus's probe of every lock acquisition (`r3a-opus-probes.rs`) becomes a test, tidied, instead of a deeper lane |

Done as decided, with two notes. Row 4: a finite start that asked was told `planned`, so after samples its refused restart is nameless, as before 3a. Row 6: not reproduced on receive Replay (the queued start's ready instant already lies after the readout of the segment before it), so nothing changed there. Also: the judges of the bench harness that have their own verdict for a loss (`bundle_tx.rs` R2, `replay_run.rs` `served`) do not count a refusal that follows `DEVICE_LOST`; the others keep counting.

## Second round (Neon, 2026-12-28): FAIL, 2 majors, 5 minors

The second round in a row with a major in production code, so neither is patched where it was found (AGENTS.md, 2-FAIL cap): each fault came from a decision standing beside the path it belongs to, and goes back into it.

- Major 1 (after a refused restart, a late command at or past the segment's own bound gives a row and never ends the segment): the guard before the arm goes. A late command takes one path in every state: the cut, the bound, then the restart; `RestartRefused` only replaces the command to the device by a row, at the place where the command would go out.
- Major 2 (row 6 is real: on receive Replay, when the segment before was refused, a `Stop` moves the start behind it during its LO wait, and it vanishes; the closing note above was wrong): "this configure was abandoned because its start moved" is decided once, in the function of `Streams` that both receive paths call to refuse a planned segment, and they only act on its answer. No copy of the test in `replay/rx.rs`.
- Minors 1 to 4 (a stale expectation in UR's test table; a late command at the bound, the row and a cut after sample 0; a silent finite segment is lost; a finite start that asked, after samples): accepted, each with its test and row. Minor 5 (the bench judges only through their helper): one case through `fault_reasons`; `served` is left.

## Third check (Neon, 2026-12-29): FAIL, 1 major

Both majors of the second round are gone in every state it names. New: on receive Replay the readout queue took a `release` at the measured now before `Streams::refuse` found that nothing is refused, which could delay later readouts against RM-40 and the Mock. Accepted, by the reviewer's fix: the `release` stands inside `Streams::refuse`, behind the decision, so there is no caller that can order the two wrongly. The test was first seen to fail on the old order (floor 403.2 ms against 402.2 ms). Also added: a configure the device itself refuses while the start moves is still refused by name; a late command just before the bound; a refusal before the loss still counts in R2. Rows N44-3a-49 to 51. Not added: a refused restart entered after samples (N44-3a-47 and `rm_44_after_a_refused_receive_start` cover its telling). The re-check of this order goes with the review of 3b, on the merged code.
