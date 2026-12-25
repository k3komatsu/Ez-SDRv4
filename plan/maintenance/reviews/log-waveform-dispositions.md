# The action log names each Action's waveform — dispositions

Owner, 2026-12-25: a log entry gets an optional `waveform`, the hash of the waveform that came with the Action; always written when one came, also for a refused Action. Found while checking what a replay of a Session (RS-20) needs: on MockRadio, Sessions sending A, B, A and A, B, B had the same `inputs` and the same action log, and only the radio's own `bursts` section told them apart. Astra preferred a separate recording made by a future frontend; the field was chosen because Manifests written before that frontend exists would otherwise never hold the order.

| Reviewer | Finding | Severity | Disposition |
|---|---|---|---|
| Astra | An `Adopt`'s token stays in the action log, against pre-freeze audit F41 | major, older than this change | fixed here: `SessionLog::append` empties it (RS-24). The server refuses Detached Leases but forwards an `Adopt`, so a client that presented some other Run's token there had it logged; the Python API has no such call |
| Astra, Neon | The refused Action reuses a known body, and `inputs` is not compared | minor | fixed: a body of its own, and `inputs` holds each hash once |
| Neon | Spec 04 §4 writes `optional T`; spec 06 KC-28 still says no test covers a refused compile | minor | fixed |
| Neon | Three hunks belong to the surface change | minor | kept: they are Neon's minor findings on that change, found while its gate held the tree |

Added by the orchestrator: `Reply` in `ezsdr-server` allows clippy's `large_enum_variant`, which the larger entry tripped.
