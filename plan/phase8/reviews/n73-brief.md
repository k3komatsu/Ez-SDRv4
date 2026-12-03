# #73 S2+S3 — briefs (phase A, S2, S3, the fix round after Sol's code review)

---- brief.md

# #73 S2 + S3 — capture without a file (note 53) — phase A: test plan only

Worktree `~/local_work/Ez-SDRv4-n73`, branch `work/n73` (base main `7d84bd95`; 8b-4 and #97 S1 have landed). **Phase A is read only**: write nothing in the worktree. Never touch `~/local_work/Ez-SDRv4` (the main tree, where another lane may start), `~/local_work/Ez-SDRv4-bench` or `v3/`. Work dir ``. If you build to check a fact, use `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0` with temp files on /tmp. Prefer `python3 plan/maintenance/tools/remote/rdev.py -- cargo …` so the shared host stays quiet.

**Risk: risky.** The step covers a lifetime (the bytes of an in-memory capture, held per Session and evicted oldest first), state shared across threads (the Sink's data thread writes while the server's control path reads), and a protocol shape (`read` of `mem:`, `not_held`, `capture_memory`). AGENTS §9 steps 2–3 apply: phase A writes the test plan, Sol reviews it, and phase B implements S2 and then S3 as two sub-steps of one risky step. S4 (Python, not risky) follows as its own step.

## Read first
- **The decided design: `plan/phase8/53-capture-in-memory.md`, whole.** In particular:
  - §1, §2 (the user contract), §3 (every decision a–h), §4 (sequences Q10–Q37 for S2 and S3, and Q53 for the bench), §5 (every spec sentence and KL to change), §6, §7, §8;
  - `plan/phase8/reviews/n73-decisions.md` (the owner's D1–D10, R1–R4, O1, O2);
  - `plan/phase8/reviews/n73-fable.md`.

  These decisions are settled; do not reopen them.
- **The 2026-12-02 refresh: `design.md`**, all of it. It is a recheck against main `df2db852`, with deltas Δ1–Δ7 that override note 53 where they differ:
  - Δ1: R3 is already done, and Q34 is only a regression check.
  - Δ2: the answer goes through `emit_answer` under RS-34b.
  - Δ3 and OQ1: the #73 KL entry takes the next free number. 8b-4 took KL-49…51, so it is **KL-52**. Its text is the orchestrator's at landing; you list what it must say.
  - Δ6: 8b's N devices.
  - Δ7: drifted line citations.

  Also read its §3 (questions settled), §5 (the promise check) and §8 (the implementation sketch and mutation-row candidates). OQ1 is decided: the memory figures are an INFERRED Ceiling, S3 measures them once and replaces them, and then a P3 issue is filed.
- **What #97 S1 landed** (do not redo): `plan/phase8b/reviews/n97-{brief,dispositions}.md`. In the code:
  - the server's `Body::{Bytes, File}`;
  - `write_reply`'s 64 KiB copy;
  - the client's `_read_into`.
- **Code:**
  - `crates/ezsdr-sink/src/lib.rs` (keys, verbs, payloads) and `crates/ezsdr-sink/tests/sink_vocabulary.rs`;
  - `crates/ezsdr-sink-capture/src/lib.rs` (the capture Sink, `emit_answer`, the request queue, the SigMF writer);
  - `crates/ezsdr-hostmem/src/lib.rs` (the `HostPool` idea for the chunk pool, decision 16);
  - `crates/ezsdr-server/src/{lib.rs,catalogue.rs,protocol.rs,transport.rs}` and `crates/ezsdr-acceptance/src/rig.rs`;
  - the server's tests (`crates/ezsdr-server/tests/protocol.rs`);
  - `schemas/` for the protocol documents, and `plan/maintenance/tools/` for how schemas are regenerated (`schema_freeze`).
- **Spec:**
  - `design/10-host-data-path.md` HD-6…HD-16;
  - `design/16-easy-api.md` EA-4, 5, 6, 7, 10, 13, 14;
  - `design/04-run-and-session.md` RS-34b, RS-44;
  - `KNOWN_LIMITATIONS.md` KL-27 (and KL-5, 21, 22, which are S4's).

  Rule format is AGENTS §2 (`rules.py`).

## Scope
- **S2 (Sink and store; the Sink and the store alone, with blocks given by hand).**
  - The key `sink.capture_in_memory_samples` and the verb `capture_in_memory` (HD-6).
  - The store type: a per-Session cap C counted in written bytes summed over the recorders; a chunk pool; eviction of the oldest completed, unread capture only when needed; never evicting a capture in progress.
  - When a capture is not held: one that does not fit even after eviction, one over the cap from the start, or an allocation failure (`try_reserve`). In every case the record is the same whether held or not.
  - The `mem:<output id>/<artifact id>` URI.
  - The hash and `size_bytes` cover every byte.
  - HD-14 when the Run has no store.
  - Partial captures (HD-13).
  - No SigMF meta for `mem:` (HD-15).

  S2 adds a verb that nothing sends and a store that nothing wires, so the tree stays green.
- **S3 (the server).**
  - A store per Session, passed to `assemble` (`catalogue.rs`); `rig.rs` passes `None`.
  - `read` of `mem:` serves the bytes once and then forgets them (D6, D8), streamed through S1's path, with the store's lock released before the body is written.
  - `not_held` and its three causes.
  - `capture_memory` in `Connect`/`Connected`.
  - `ErrorKind`.
  - The regenerated schemas.
  - KL-27 text, and KL-52's content as a list (orchestrator's text).
  - A measurement of the memory growth per capture (OQ1). Define the measurement; it may run in phase B as a test that prints numbers, not as an oracle.

  The Python client still sends `sink.capture` throughout, so the tree stays green.
- **Not here:** S4 (Python `keep=`, the pre-send check, `CaptureGap`, `pieces`, `capture_memory` in the client, the test audit of Δ5); Q53 on hardware (a later bench, after S3); any Kernel change (note 53: Kernel unchanged).

## Deliverable
`test-plan.md`:
- **Sub-steps S2 and S3**, each leaving the tree green. For each sequence (Q10–Q37 as refreshed, plus what your reading adds):
  - its test (new or changed), the rig and the assertion;
  - how the assertion observes the behaviour, and the wrong behaviour that fails it;
  - its timing dependence: none wherever possible, and no wall-clock oracle. Cross-thread sequences use an explicit handshake or a manual clock, never a sleep.
  - its mutation rows: Rust token anchors, the smallest unique text, with the killing test named. Start from §8's candidates; the lock-held-while-writing row is detected by an event or declared `"kill": "bound"`.
- **The choices note 53 left to this test plan:**
  - the chunk size;
  - where the first-touch allocation and page faults happen, off the data thread (decision 16);
  - how the store is shared between the data thread and the control path (lock scope);
  - what "taken once" means when a `read` fails halfway.

  Give the evidence for each (`path:line`), marked VERIFIED or INFERRED.
- **Every spec sentence to change**, as draft text in rule format: HD-6…16, EA-4…14, KL-27. List KL-52's content.
- **For the owner** (user-visible; one recommendation each, with the rejected alternative): any refusal or `not_held` text, or protocol field, that note 53 did not fix exactly. Note 53 fixed most; list only what is still open.
- **The callers** of `assemble`, `Connect`/`Connected`, the Sink's constructor and the capture request path, and how each changes.

Report in short Japanese:
- the plan's path;
- the sub-step split;
- the choices settled;
- the sequences you added;
- the owner items, each with your recommendation;
- open questions.

## Rules
- Phase A is read only.
- Mutation rows run only through `remote_mutate.py`, later. Never run `mutate.py` locally, and never put a mutant in a tree.
- Build output never goes in the tree. Temp files go on /tmp.
- Kill by PID only, never `pkill -f`. Keep the host's load low (it is shared).
- Errors seen in earlier steps, to avoid:
  - adding mechanisms the plan does not need;
  - hiding a sequence inside a helper, so that the assertion cannot be read;
  - a test whose verdict depends on when the test thread runs (note 51's rule).

---- brief-b-s2.md

# #73 — phase B, sub-step S2 (Sink and store)

Worktree `~/local_work/Ez-SDRv4-n73`, branch `work/n73` (from main `7d84bd95`). You may edit only this worktree. Never touch `~/local_work/Ez-SDRv4` (lane 1 works there), `v3/`, or any other worktree. Its `.cargo/config.toml` already puts build output outside the tree. Temp files on /tmp. Kill by PID only. No commits (the orchestrator commits the sub-step after its review). Run `cargo fmt --all` before you report.

## Read first (all in ``)
- `brief.md` (phase A: scope, rules, the errors to avoid) — its §Scope S2 is this sub-step.
- `test-plan.md` (v2) — your plan.
- `plan-dispositions.md` (Sol's review), `recheck-dispositions.md` (the one re-check; R1–R13), `decisions.md` (settled; owner decisions (a), (b), and the rounded-charge wording confirmed 2026-12-03).

## Order
1. **Fold R1–R13 into the plan** (v3, in place; add rows to its top table). No further plan review: the sub-step review checks them.
2. Write the S2 tests that R1–R13 add or change **first**, and see them fail for the stated reason where the code to fail exists.
3. Implement S2 per the plan. Keep to the plan's mechanisms; add none it does not need (report any you had to add, with the reason).
4. Spec text S2 makes false (HD-6…16 as the plan lists for S2), in rule format; `python3 plan/maintenance/tools/rules.py --base 7d84bd95` passes.
5. Mutation rows for S2 in `plan/maintenance/tools/mutations.json` (Rust token anchors; each `old`/`old2` matches once through `plan/maintenance/tools/anchor.py`), including the existing rows the plan's §6 says S2 re-anchors (old verdict preserved). Do **not** run them: the orchestrator runs them through `remote_mutate.py`.
6. Tests: `cargo test -p ezsdr-sink -p ezsdr-sink-capture` and whatever the plan names for S2, plus `cargo clippy --workspace --all-targets` and `cargo test --workspace` once at the end (or `python3 plan/maintenance/tools/remote/rdev.py -- <cmd>` to keep this shared host quiet). New tests whose verdict depends on thread timing run 20 times.

Self-review is waived (decided by the orchestrator: the Opus + Terra sub-step review follows).

## Report (Japanese, under 40 lines)
Files changed; tests added (name → plan id); rows added and re-anchored; test results with counts; anything not closed or any deviation from the plan, with the reason; open questions.

---- brief-b-s3.md

# #73 — phase B, sub-step S3 (the server)

Same worktree, branch and rules as brief-b-s2.md (S2 is committed on work/n73 as 0d8f07b6; no commits; fmt; mutation rows not run; kill by PID; temp on /tmp; PYTHONDONTWRITEBYTECODE=1; save the final `cargo test --workspace` output to /tmp/n73-s3-workspace.txt).

Scope: brief.md §Scope S3, as test-plan.md (v3, S3 part) plans it, with every S2 decision since (review-s2-dispositions.md, recheck-s2-dispositions.md). In short: one store per Session passed to `assemble` (`rig.rs` passes `None`); `read` of `mem:` serves the bytes once through #97 S1's streaming path with the store lock released before the body is written (`Taken` keeps the chunks until `Handled` drops); the read gate (only a reported artifact, T-S3-09); `not_held` and its three causes; `capture_memory` in `Connect`/`Connected` (framed invalid then valid, as planned); `ErrorKind`; regenerated schemas (`schema_freeze` green); the real two-recorder server test T-S3-08 with independently expected samples per output; T-S3-13 transport failure through `serve`; lifetime tests; OQ1 measurement as an ignored test printing numbers (separate processes, equal pool baseline, tombstones reported separately).

Text: the spec sentences the plan lists for S3 (EA-4…14, HD as needed) in rule format, one topic per rule, `*Test:*` on its own line, lines within `rules.py` limits; KL-27 corrected. **KL-52**: do not write it; list in your report what it must say (the INFERRED memory figures until OQ1 replaces them, tombstone growth per capture, the refill-start-failure fallback, the rounded charge).

**Owner-visible text — stop and ask before fixing it:** the exact `not_held` texts for the three causes. Draft them with the confirmed form (this capture's rounded charge, "counted in whole 64 KiB chunks"); for the cause "captures in progress alone exceed the cap", draft one version that also names the in-progress total and one that does not, and put both in your report without choosing — the tests pin the text the orchestrator gives you later; until then pin your first draft and say so.

Order: failing-first for T-S3-08, -09, -13 where the code to fail exists; then implement; rows for S3 and the re-anchors §6 lists for S3 (Phase 6 F18 etc.). Report in Japanese, under 40 lines: files, tests (name → plan id) with counts, rows, the two text drafts, KL-52 list, deviations, open questions.

---- brief-fix-code.md

# #73 — fix round after Sol's code review

Worktree ~/local_work/Ez-SDRv4-n73, branch work/n73 (S2, S3 and the row fixes are committed; do not commit, push or rebase). Same rules as brief-b-s2.md: `cargo fmt --all` before reporting; temp files on /tmp; PYTHONDONTWRITEBYTECODE=1; kill only by PID; never run mutate.py or apply a mutant in a tree; build output stays out of the tree (the worktree's .cargo/config.toml is set).

Read sol-code.md and sol-code-dispositions.md in . Fix K1–K6 and K8 as the dispositions say; K7: rerun the ignored OQ1 measurement in `crates/ezsdr-server/tests/capture_growth.rs` (1 and 2 channels) and save the whole output to oq1.txt; do not edit KNOWN_LIMITATIONS.md.

Order: the failing-first tests for K1 and K2 first (record that they fail on the current code), then the fixes. Note 51 rule: no test verdict depends on when a thread runs; bounded waits use the existing helper and its `EZSDR-INFRA:` marker. New mutation rows go in plan/maintenance/tools/mutations.json in its existing 1-space format (edit, never rewrite the file), token anchors for Rust; `python3 plan/maintenance/tools/rules.py --base 7d84bd95` must pass. Do not run the rows; list them with their killer tests. Run `cargo test -p ezsdr-sink-capture -p ezsdr-server` (repeat the new concurrency tests 20 times) and save the final `cargo test --workspace` output to /tmp/n73-fix-workspace.txt.

Self-review is waived (the Opus + Terra re-check follows). Report in Japanese, under 30 lines: per finding what changed (path:line), tests (name → finding), failing-first evidence, rows, OQ1 figures (per capture RSS and Manifest, 1 and 2 channels, pool counts equal), deviations.
