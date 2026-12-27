# A refused setting is not kept (A11, D20): dispositions

Design: [40-refused-setting.md](../40-refused-setting.md). Reviews of the code, 2026-12-28: Opus FAIL (1 major, 5 minor), Neon FAIL (1 major, 6 minor). Neither found a fault in the Kernel's configuration, the lock order or the radios' refusal routes.

| Finding | Severity | Disposition |
|---|---|---|
| Opus 1: a bad `at` raises after the values were taken, and they stay | major | taken: any failure but the end of the Run sets the values back (row A11-25) |
| Opus 2, Neon 1: a set-back that is refused hides the first refusal and stops the rest | minor / major | taken: the first failure is raised, every key is tried (A11-26) |
| Opus 3, 4, Neon 6: docstrings of `effective`, `submit` and the channel properties; the `repeat` row of EA-16 | minor | taken; "not kept" now speaks of a radio, since a recorder's request keys stay until captures become Commands (B11) |
| Opus 5: gaps in the design's record | minor | taken here: K11(a), K11(b) and A11-18 were not built. A11-18's mutant does not compile (`finished` is an `FnOnce`). K11 has no test: read in the code, each Run makes its own `Configuration`, and the freeze empties a queue without counting its entries as finished. The Sink's part waits for B11 |
| Opus 6: the reverse order is not tested | minor | taken (A11-27) |
| Neon 2: finished updates of a quiet instance stay in `pending` | minor | not taken: the values shown are right, the size is that of one burst, and 16,000 refused updates took 13.6 s on a debug build |
| Neon 3: a component's update between send and set-back is overwritten | minor | taken as a `shortcut:` comment; it needs an atomic request |
| Neon 4: `start` reads the current instant before it sends the values | minor | taken: read after them, as before this change |
| Neon 5: MR-37 names the old call | minor | taken |
| Neon 7: K11(a); `gain=6` also matches `gain=60`; `submit` when a refusal ends the Run | minor | the last two taken; K11(a) as above |
