# Dispositions: sub-step 3b, a transmit start on a real radio is answered

Reviews of 2026-12-29 on `697c2a29`: Opus PASS (2 minors; 5,399 random scripts and 21,587 runs with a loss or a `Stop` at a random lock, no breach), Neon FAIL (2 majors, 3 minors). Neither found a fault in the last receive fix (`Streams::refuse` and the readout queue).

| # | Finding | Decision |
|---|---|---|
| 1 | Neon 1: a start booked while the Run is being stopped is cancelled by `Tx::shutdown` after its last sweep and gets no answer | Accepted, as a minor: RM-44 promises an answer while the Run lives, and this is its end. The shutdown reads the list once more after it has cancelled, by the same function; no second sweep. Test at `tx_book_cut_checked` with the clock past its origin, and a row |
| 2 | Neon 2: the test of a begun repeat whose reopen failed passes when the repeat is refused by name | Accepted: asked and not asked, the nameless refusal and no named one; a row |
| 3 | Neon 3: a failed first send against a loss, and the loss before it is told, have no transmit case; the row-only branch of `tell_refusal` has no mutation row | Accepted |
| 4 | Neon 4: a switch taken but not yet sent, whose repeat underflows, is refused with the underflow's reason instead of the cancellation's; no test of a switch refused by its own first send | The reason stays: one true refusal, and the condition is shared with the Mock. The test and the row are added |
| 5 | Neon 5: a `Stop` that cut the start at sample 0 still marks the readout queue; held waveforms are dropped under the lock at a failed reopen | The first stays: harmless by the finding itself. The second is accepted |
| 6 | Opus 1: with a `Stop` or a loss queued, three ends are still refused by name, against UR-22's sentence | The sentence is narrowed to the ends that look (abandon, dispatch, a send that took nothing). The others report a fault of the radio, which is true whatever else is queued |
| 7 | Opus 2: the injected loss or `Stop` runs only on a device without faults, with every start asking | Accepted: two scripts more, a reopen that fails and a held tail that fails, and one start of each that does not ask |

## Re-check (Neon, 2026-12-29): PASS, 3 minors

Taken into 3c's round: the open booking of a failed reopen is freed outside the lock as the held ones are; two tests also look at the Manifest's row (a refused configure whose start the loss took, a cancelled switch's note), each with a row. The third, a booking read after `cancel_all` when uhd-control outlived its join, goes with what 3c found:

**A burst booked after the Run's stop.** `Provider::stop` ends the streams and then joins uhd-control; a `tx_burst` already in uhd-control's hand was still booked behind the halt, since a transmit segment is cut only before its origin. Its owner could begin it, and with a near `at` send it, until its own `Shutdown` came. Older than this work, on both transmit paths. Decided: `book_burst` refuses it by name in the section that would book it (UR-26). Row 1's second look at the list in `Tx::shutdown`, and 3c's like it, then have nothing to find, for an owner that is joined, and go again (one that `Provider::stop` gave up on after 1 s may leave a start unanswered: the Run is over).
