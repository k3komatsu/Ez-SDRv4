# Dispositions: sub-step 4b, `aligned` waits at its end and a passed instant is refused

Reviews of 2026-12-29 on `ee8cffdd`: Opus FAIL (1 major, 1 minor; 468 random blocks over two radios and 45 random scripts of single calls, no other failure), Neon FAIL (3 majors, 4 minors). Both passed the fix rounds of 3c and 4a.

| # | Finding | Decision |
|---|---|---|
| 1 | Opus 1, Neon 1 (major): on a radio without a command lead, `rx.start(at=t, samples=n)` returns after `t` where the segment's clock has a coarser lattice than one sample (30.72 MS/s), so `capture(n, at=t)` is refused | Accepted: the lattice step (the numerator of root ticks per sample, RM-25), and an instant on a SampleClock converted first, by the function the refusal uses. EA-16i says so. Tests at 30.72 and 3 MS/s and with a SampleClock's instant |
| 2 | Neon 2 (major): `rx.start` asks for `status` twice before it refuses a passed instant | Accepted, as a minor: the refusal is right and nothing is submitted. Judged first; the test counts every request |
| 3 | Neon 3 (major): a `RunEnded` at a block's end carries the refusal of a start that was already answered, whose own warning is then lost; the test for a block's end never reached it | Accepted: only of the starts still waited for. The test must reach the block's end, and has a case with both |
| 4 | Opus 2, Neon 9: the radio's text on a `Stop` that was not confirmed stands inside "was refused ... did not take effect; ask again"; and it says "after your Stop" of a port that had ended before | Accepted: for a `Stop` the client gives the stream and the radio's reason, nothing else; the radio's second text drops "after your Stop" |
| 5 | Neon 4: a `bool` as ticks is judged as a number | Accepted |
| 6 | Neon 5: `aligned(None)` is a block that refuses nothing | Accepted: refused, naming `sdr.after` |
| 7 | Neon 6: no test of a block over two radios, of more starts than the events' bound, of what a block's end tells | Accepted |
| 8 | Neon 7, 8: one sentence in EA-16, one in `Session.stop`'s docstring; an unused variable | Accepted |
| 9 | Found by the acceptance suite: a docstring of `Rx.start` names a device profile (`v58_10`, EA-18) | Fixed: "on a radio that needs no lead" |

## The re-check of the fixes (Neon, 2026-12-29, on `cc2d8897`)

The RF envelope change passed, the fixes of 4b failed with two majors in `session.py`. It is the second FAIL of 4b with a major in production code, so the lattice step is no longer patched: the client does not compute it any more and reads it from the clock the radio registered (one home for the ratio, the radio's).

| # | Finding | Decision |
|---|---|---|
| 10 | Major: the step from the rate's decimal is centuries long at 200 MHz / 300 and 606 other X3xx rates, so a start that is far later than asked returns at the asked instant | Accepted, as above. Test at 200 MHz / 300 behind a long segment: it returned 105 ms early before |
| 11 | Major: an `at` whose `domain` is no domain raises `TypeError` or `KeyError` | Accepted (a mistake of the caller, so a minor): the server refuses it, as before |
| 12 | Minor: no test holds the literal text of `stop_unclosed` | Not done: UR-39 states it |
| 13 | Minor: the envelope names stream 4294967295 for a larger number | Not done: SB-2a admits no such stream |

Neon's re-check of rows 10 and 11 (`96b4a649`): PASS, three minors. Taken: the clock is looked up only when the segment begins later than asked, and asked for when this stream's is not in the last listing; the test counts the requests the server got. Not done: a first receive Replay segment has no listed clock, so the call returns up to one step (at most 5.12 µs) later than EA-16i's instant, 5 ms before the segment.
