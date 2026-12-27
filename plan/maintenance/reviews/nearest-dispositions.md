# Dispositions: `nearest` chooses, `range` filters (A17)

Reviews of 2026-12-28: Opus FAIL (one major), Neon FAIL (two majors). Opus compared the grid functions with a brute-force model on 2.1 million random cases without a difference. No hardware run.

| Finding | Disposition |
|---|---|
| Both (major): a `nearest` on a key no Provider may coerce (a channel's `stream`, `ext.` keys) was admitted and then refused at `prepare` | taken: any applied value of a `nearest` is judged by its bounds; the tolerance stays with coercible keys; row A17-33 |
| Neon 2 (major), Opus 4: a test of SB-5 still used the withdrawn `min`, so it could not fail for its reason | taken |
| Neon 3: a wrong-kind upper bound was not told when the lower one decided | taken: both bounds are read |
| Neon 4: rounding on a whole-number grid near -0.5, past 2^52, and `-0.0` | taken; no shipped grid reaches it |
| Both: the refusal of a wide `range` read badly without bounds | taken |
| Both: `min` and `max` answer only with the list of kinds | SB-5 says what to write instead; a text of its own for two kinds no released version had is left out |
| Both: comments that named `Min` and `Max` | taken |
