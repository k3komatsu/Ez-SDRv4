# The late rule (note 42 section 4): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (1 major, 5 minor), Neon FAIL (4 major, 4 minor).

| Finding | Disposition |
|---|---|
| Opus 1 (major), Neon 2: a later `start`, an untimed one or a `stop` drops the instant an on-time segment began at, so its capture raises | taken: every timed start instant is kept; the two programs are tests at 3 MS/s and 30.72 MS/s |
| Neon 6: the end-to-end test passes with a wrong stream key | taken: those tests run at fractional ratios |
| Neon 4: the lateness is divided by the primary root's rate | taken: the capture's own root rate |
| Neon 7: another stream's start costs a `status`; a raw Target without `path` raises `KeyError` | taken: only the capture's own domains, and a start's only when its clock begins after `at`; the `stop` bookkeeping is gone |
| Opus 2, Neon 3 (major): one end told twice | taken, Opus's way: the expiry tells nothing, the device's report does; a short send marks its device burst. UHD 4.10 `radio_tx_core.v` raises an underrun whenever a burst without end-of-burst runs out of data (source; unmeasured for this path), and the FakeDevice reports it |
| Opus 3: a stopped burst told as lost | taken: a Stop, halt or loss queued by the send's completion leaves the note only |
| Neon 1 (major): an overflowing move is refused with the bound's tick | taken: the moved start's tick |
| Neon 5, Opus 6: untested branches | taken: `\|\| switch`, the held sample's send and the overflow refusal have tests and rows; `switch_at_cursor()` went with the expiry's event |
| Neon 5: a finite continuation whose held-sample send takes nothing drops the burst before's last sample silently | taken: the sample is not sent again (the close carries zeros), so `TX_UNDERFLOW { lost }` is emitted beside the refusal |
| Opus 4: after a `stop`, an instant before the stopped burst's end is refused as an overlap, not with RM-14's text | not taken in code: the record does not tell a stopped chain from a playing one at this point; EA-16 now says what happens |
| Opus 5, Neon 8: stale texts | taken |

## Neon's re-check, 2026-12-28: FAIL (3 major, 4 minor)

The round simplifies both rules instead of patching them.

| Finding | Disposition |
|---|---|
| 1 (major): a component output's clock has no `stream` (`KeyError`) | gone with `_starts`: only a receive stream's clock has the allowance; tests use both wire shapes |
| 6: an unrelated earlier `start` excuses a late capture | gone with `_starts` |
| 4: the end-to-end test never enters the branch | taken: instants off both sample lattices; it fails with the allowance removed |
| 2 (major): a short send marks an earlier device burst | taken: one function tells an end and marks the open device burst's report only; a report is silent only when every burst it retires is marked |
| 3 (major): an expiry is never told when the streamer is reopened before the report is read | taken: the expiry tells at once, through the same function |
| 7: a queued Stop's `COMMAND_REJECTED` suppression is untested | taken: assert and row |
| 5: the refused tick at the clock's end | not taken: 2^63 ticks at 200 MHz are about 1 400 years |


## Neon's third review, 2026-12-28: FAIL (3 major, 3 minor)

All taken.

| Finding | Disposition |
|---|---|
| 1 (major): the `ratio.numerator` allowance excuses a capture served by a later segment at a fractional ratio | no allowance when an earlier clock of the stream had a sample at or after `at` (from the listing's `ended_at`); before T0 by less than a lattice step it stays, since nothing earlier could exist |
| 2 (major): an expiry over a held sample alone is untold | the guard includes the held tail |
| 3 (major): a pause at expiry whose close reopens the streamer is untold | told at the expiry with `resumes_at`, in that case only |
| 4: RM-11 states the old rule | rewritten |
| 5: a report drops an untold burst's `resumes_at` | taken from the newest reached burst not yet told |
| 6: a stale comment and line numbers | updated |
