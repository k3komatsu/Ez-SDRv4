# Loss reports and build identity (KL-8, KL-24, KL-28, KL-64): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (1 major, 7 minor), Neon FAIL (4 major, 4 minor).

| Finding | Disposition |
|---|---|
| Opus 1 (major), Neon 4: `build.rs` names another checkout's commit when two share a target directory, or another repository's from a vendored copy | taken: the package's directory is read when the script runs, and its place in the checkout must be `crates/ezsdr-server/` |
| Opus 2, Neon 4: an inherited `GIT_DIR` names an unrelated repository | taken: `GIT_DIR` and `GIT_WORK_TREE` are removed for each call |
| Opus 3: a build without git never looks again; staging any file rebuilds | taken: the sources are watched before the early returns, `index` is not |
| Opus 4, Neon 8: an embedding's `run.build` is described as the program's | taken: RS-38, `BuildInfo` and `run_process` say it is the runtime library's |
| Opus 5, Neon 7: a cancelled capture takes a mark at its end, which may be the next capture's first instant | taken as a statement in KC-42: `partial` does not tell a cancel from a cut, and a member for it is not worth its keep |
| Opus 6: a complete capture whose end is no whole primary tick takes that tick's mark | taken: KC-42's sentence is limited |
| Neon 3 (major): the closing instant was taken as one more primary tick, so it was lost at the end of `i64` and took neighbours on a clock finer than the primary root | taken: it is compared as an instant of its own clock (row NL13). An empty partial capture still takes it: that sample is the first it wanted |
| Neon 1, 2 (major): NX-7 and two of KC-27's Ceilings stood twice after a rebase, the older ones false | taken |
| Neon 5: a test edit rebuilds the server; a packed branch without reflogs is not watched | not taken: `modified` says whether any source under `crates` changed, and reflogs are on by default |
| Neon 6: the refusal for a stopped component allocates and locks on a data thread | taken as a statement in NX-8: such an Action is an error, not a hot path |
| Opus 7, Neon 8: stale texts; a child's own build was never given in the test; the Replay test did not look at the loss | taken |
| Opus 8: the renamed test needs the renames file | known: it is given to the gate |

First gate (`honest-radios`, 2026-12-28): five rows did not die. RX4-37: a port with no word is a whole loss either way now, so the branch went, with its row. P186: a tune of a stream nobody reads is no longer heard, since each channel draws from its own stream; the guard stays (it keeps unread models from growing) and its row went. P196 names the test that hears the first segment's phase. C-05 now takes the noise from a radio with a front end: noise drawn early no longer changes anything. S4B-48 was a fault of the host (`infra marker`).
