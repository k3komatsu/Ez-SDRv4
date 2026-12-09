# 8c-1 — brief, launch 1: the test plan (2026-12-08)

Repository: the main tree the main tree, branch `main`, start commit `40a6873b` (lane 1; lane 2 works in the second lane's worktree and does not touch these files). Read AGENTS.md first (§2 spec format, §6, §7, §9). This launch writes **the test plan only** (AGENTS §9 step 2): no code, no spec edits, no commit. The plan goes to Sol's review before any code.

## What 8c-1 is
The first implementation stage of 8c (RFNoC Replay as a per-radio opt-in "Replay radio"). Design (decided, read it whole): `plan/phase8c/01-replay.md` — the stage row is §10.1 `8c-1`, the sequences §10.2, the contract §3, the decisions §4 (D1–D5, B1, B7, M1–M5, #142), the principles §5, the promise check §6. The owner's and orchestrator's decisions after the note, including every value from the bench: `plan/phase8c/01-replay-decisions.md` (read every entry dated 2026-12-08). Bench evidence: `bench/2026-12-08-8c-probe2/README.md`, `bench/2026-12-08-8c-1gbe/README.md`. Line numbers in the design are at `a16aabda`; re-verify every `path:line` you rely on.

Scope of 8c-1 (§10.1 row; Vocabulary and Mock only — no UHD Module code, no C++, no FakeDevice Replay model, those are 8c-2a/2b):
- Pure functions in `ezsdr_radio` (`crates/ezsdr-radio`), called by both Providers later: the DRAM share (port → bytes; counts receive ports from the start, D9; one 8192-sample zero region per device, shared, never overlapping a share — the owner's three guards for the zero region are in the decisions file); tiling of a short period (§4.11, K = 4096 words provisional); the capability values per binding; the earliest start of a Replay repeat = decision time + max(device lead, issue lead) + C + ⌈bytes / U⌉ (bytes after tiling, summed over the radio's ports; C and U declared per link speed: 10 GbE C = 10 ms, U = 380 MB/s; 1 GbE C = 15 ms, U = 95 MB/s; issue lead 5 ms); the Replay radio's Stop bound W(rate) = T + N / rate (T = 10 ms, N = 74 752 samples, a new declared key); a repeat right after a Stop starts no earlier than the Stop bound plus the upload (in sequence, N6); a layout that needs more Replay ports than the device has (F6); a period longer than 1 s played as k = ⌈period / 1 s⌉ equal parts (Q2 and the equal-parts entry; the pure function only — the feeder is 8c-2b).
- The binding selector `replay` (D1, default off); the Replay radio's refusals (`send`, switch: D2; odd length, longer than the share minus the zero region: S3–S6); RM-32 no longer counts a Replay radio's transmit (D4).
- New declared keys: `radio.perf.tx_upload_bytes_per_s` (RM-35 `UpperBound`), the fixed upload term C, and N (names as the design or your plan proposes; the plan says which RM-35 comparison each gets). Schemas regenerated, `schema_freeze` green, no version bumps (AGENTS §6).
- The Mock's Replay radio: the upload delay, a seamless repeat, no lease, the rate-scaled Stop bound, the refusals; the Mock `x3xx` host radio's repeat set to 4 294 967 295 / 1 (§10.1).
- Values from the bench are used as the decisions file states them, with their conditions.

**Risky** (a deadline: the upload term in the earliest start and the Stop bound; the boundary between the Mock and the device it stands for). Sequences for 8c-1 (§10.2, expectations there): S1, S2, S3–S6, S7, F2, F3, F6, N5, N6. Where §10.2 says "both", 8c-1 covers the Mock side and the pure functions; the UHD side is 8c-2b.

## The test plan (write it to `review directory/test-plan.md`)
For each sequence: the test (name, crate, file), what it asserts, how the assertion observes the behaviour (no sleep as an oracle; the Mock's virtual time), and the wrong implementation that would fail it. Also:
- the pure functions' cases at the boundaries (exact fit, one word over, the zero region adjacent to a share, rate grid 1/5/10/50/200 MS/s for W, 10 GbE and 1 GbE for the upload term, a period of exactly 1 s and just over);
- every spec text the stage makes true or false (§10.1 row's list: spec 07 RM-4, RM-6, RM-7, RM-11, RM-13, RM-14, RM-15, RM-16, RM-20, RM-28, RM-29 (its error, the decisions file), RM-32, RM-35, RM-37; spec 09 MR-2, MR-3, MR-16, MR-17, MR-25, MR-32, MR-42; spec 16 EA-16; the schemas), and which test each new rule's `*Test:*` line names;
- the tests whose expectations come from a rule this stage changes (the parity fixture `crates/ezsdr-acceptance/tests/x3xx.rs:248`, any `#[ignore]` hardware test computing from RM-16, RM-32 or the repeat key): an audit table (test, expectation, still right / to fix / cannot tell) — AGENTS §9 "Hardware tests and bench values";
- mutation rows you plan (id, file, the behaviour mutated, the killer), token anchors for Rust, exact substrings otherwise; they come with the code later;
- sub-steps if the stage is larger than about 1 500 lines of code and tests, each leaving the tree green;
- open questions for the orchestrator (only what the design leaves open), each with your recommendation. A refusal you would add is checked against EA-16 and the specs a user reads.

Rules: read-only except the plan file; no builds needed for the plan (if you build, through `plan/maintenance/tools/remote/rdev.py`, never locally — this PC is the bench host); never `mutate.py`; nothing under nohup. Final message: the plan's path, its sub-steps, its open questions.


## Later launches (one line each; the briefs themselves stay outside the repository)

- Launch 2: sub-step 1a, code: implement 1a (the pure Replay rules in `ezsdr_radio`) against test-plan rev 2 with the owner's O1–O3 and the plan re-check's changes.
- Launch 3: 1a fix round: the adopted findings of the 1a reviews, failing-first for M1 (the rounding of the earliest start), rows, closing checks.
- Launch 4: sub-step 1b, code: `Layout::X3xx.replay` and its reader, `Description` without `ProviderTerms`, `ReplayTerms`, the zero-TX rule, conditional capabilities, the envelope's `replay` object.
- Launch 5: 1b fix round: the adopted findings of the 1b reviews, closing checks across the four crates and the Python suites.
- Launch 6: sub-step 1c, sitting 1: the Mock's Replay radio, first half (the upload floor, the serialized link, the refusals), after the rebase onto `main` `cdcfede6`.
- Launch 7: sub-step 1c, sitting 2: the second half (Stop, the one Replay Stop fact and its window, the remaining refusals) and the closing of 1c.
- Fix rounds after the reviews of 1c sitting 1, sitting 2 and Sol's code review, and the re-checks of each, were launched with the adopted dispositions of that round ([8c1-dispositions.md](8c1-dispositions.md)) as their brief.
