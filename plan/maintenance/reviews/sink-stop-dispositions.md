# Dispositions: a Sink's failed stop keeps the artifacts it finished (pre-freeze A4, 2026-12-27)

Reviews by Opus (PASS) and Neon (FAIL), each without the other's result.

| Finding | From | Disposition |
|---|---|---|
| A capture whose write failed in `step` was listed by `stop` with a continuity longer than its file | Neon (major), Opus (minor) | fixed: the block's bytes are checked before its continuity is recorded, and a capture whose write fails leaves the queue; test and row SST-5 |
| `stop` returned a tuple, which MA-6 does not allow and its test did not notice | Neon (major); Opus preferred the tuple | fixed: `StopOutcome`, a document with a schema like `StepOutcome`; the test refuses a tuple |
| Marks can miss an artifact handed in by an abandoned `stop` | Neon (minor) | older than this change: row A34 of [prefreeze-findings.md](prefreeze-findings.md) |
| MA-25's old return type, HD-16's "fails the Run", two tests that dropped the result, metadata errors without the file's name | both (minor) | fixed |
| No test of a failing `stop` in cleanup step 4 | Opus, Neon (minor) | fixed: `ka_12_an_abandoned_wakeup_drain_stops_the_sink_before_cleanup` fails its stop; row SST-6 |
| `File::flush` cannot fail on Linux, so an error of a late write-back is not seen | both (minor) | not changed: `sync_data` would cost every capture; HD-13 says that no test covers a failed flush |
| No test of a `stop` that panics or answers `DeviceLost` | Neon (minor) | not added: MA-26 names the first gap; both paths are the ones of before |
