# Dispositions: sub-step 4a, a call of the Python client returns after its effect

Reviews of 2026-12-29 on `0daa0534` (rebased as `df4f0f43`): Opus PASS (5 minors; 151 random scripts of 25 calls, each waiting call followed by a capture that had to hold the promised signal, no failure), Neon PASS (6 minors).

| # | Finding | Decision |
|---|---|---|
| 1 | Opus 1: a waiting start whose own refusal ends the Run (a policy) raises `RunEnded` without the radio's reason, and nothing tells it later | Accepted: the reason stands on the `RunEnded` as a note, as `connect` does it. Test: a peer that ends the Run after the refusal; `close` tells nothing more |
| 2 | Opus 2: the advice to put calls into one block is missing on receive Replay | Accepted: only the sentence on `start()` is left out there |
| 3 | Opus 3: "also when it began before the call" (note 44, section 2, the text for the README) is false on MockRadio | Accepted for step 5: the README says that the capture is asked before the recording begins, or in the block; the note's sentence is corrected there |
| 4 | Opus 4 and 5, Neon 1, 2, 3: docstrings that are no longer true (`EzsdrWarning` on clipping, `connect` on T0, the set-back after a start that was booked, `Rejected.event`, `Rx.stop`), and "went out" for a receive start | Accepted. `Rejected.event` may be the `radio.START_RESULT`, which has no `reason` |
| 5 | Neon 4: EA-16d and the `repeat` row of EA-16 still say the old rule | Accepted |
| 6 | Neon 5: the slowest stream is not always the one that ends last, by up to one sample | Accepted: the largest of the streams' times |
| 7 | Neon 6: cases without a test (an answer that `events` gave already, two starts in flight; a stream nothing reads; `send` with 2 channels; a root clock that is not 1 GHz); an unused variable | Accepted, each with a row where a mutant would live |
