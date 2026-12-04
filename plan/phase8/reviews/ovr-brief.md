# overflow_restart — briefs (phase A test plan; phase B A1–A4)

---- brief.md

# overflow_restart (RM-17 = G + w) — phase A: test plan only

Main tree `~/local_work/Ez-SDRv4`, on main after 8b-5 lands (branch `work/ovr` created by the orchestrator). **Phase A is read only**: write nothing in any tree; never touch `~/local_work/Ez-SDRv4-n73` (lane 2: #73) or `v3/`. Work dir ``; write `test-plan.md` there. Builds only with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`, temp files on /tmp, `PYTHONDONTWRITEBYTECODE=1`. Kill by PID only.

**Risk: risky** (AGENTS §9 step 1): it changes a deadline (uhd-rx's receive wait, with and without a cut pending) and the boundary between the FakeDevice and the hardware (the fake's restart). Steps 2–3 apply: you write the test plan, Sol reviews it, then phase B implements.

## The decided design (do not reopen)
`design.md` (the Opus draft; its §8 is the implementation outline and test table, its §10 the file overlap) **as changed by the owner's decisions in its "Orchestrator log"**, and `fable-review.md` beside it (alternative **P**, adopted by the owner as Q1′). In short:
- `radio.timing.overflow_restart_gap_ns` stays one integer key = the fixed part **G** (140 ms on `x3xx`, 0 on `ideal`); a Spec constraint on it bounds G only (Q2).
- RM-17's bound: after an overrun the stream restarts at the latest **G + w** after r. **w = one packet at the stream's rate (min(`block_len`, the streamer's packet) samples) + the 3 ms delivery allowance, at most 100 ms**; `ideal` w = 0. w comes from **one** integer function in `ezsdr_radio::x3xx` that every caller uses (uhd-rx's UR-17 wait, MockRadio's MR-21, the measurement harness, S4, S9); the packet length is a parameter (the Mock passes its profile's 1 996, uhd-rx passes `rx_packet_samples`). Expected values (Fable §5): 1 MS/s → w 5.0 ms, bound 145 ms; 10 MS/s → 3.2 / 143.2 ms; grid bottom 98.04 kS/s → 23.4 / 163.4 ms; independent of the block length.
- uhd-rx's no-cut wait becomes that w (`quiet_span`, the end-of-stream silence test, stays block-based). **(a)** With a cut pending: the lesser of w and cut + span − now, at least 1 ms.
- **(b)** S4 and the record's overflow group measure from the reader's recorded resume instant (an `rx_stall` row written after the sleep with `"resumed"`), not from the first sample; one-line correction notes on the 2026-12-02 README and `plan/phase8/bench-results.md`.
- MockRadio overrun target = f + G + w (Q4: 145 ms at 1 MS/s, up to 163.4 ms at the grid bottom). The fake's restart adds the call's wait.
- KL-15 rewritten per design §7a as refined by Fable M1 (the term covers a notice up to one wait late; a later notice and the second channel's packet wait are INFERRED) and with only the VERIFIED limit printed now (≤ 92 ms at 1 MS/s, 65 536 blocks) — the KL text itself is the orchestrator's; list what it must say.
- The design's 208.536 ms and 240 ms rows are gone under P; re-derive every literal in design §8 under P.

## The plan must give
- The operation sequences (design §8's seven, re-derived under P, plus any you add — e.g. two channels, a packet later than the allowance with a long block), each with its expected result, VERIFIED/INFERRED basis.
- For each: the test (file, name, new or changed), what it asserts, how it observes it, the wrong implementation that fails it, and its timing dependence (none wherever possible; manual clocks; no wall-clock oracle — note 51).
- The "tests that must turn red" table and the hardware-test audit table (design §8), redone under P: each `#[ignore]` hardware test whose expectation comes from this rule, its FakeDevice rehearsal booking both sides of the boundary.
- Mutation rows: retargets of the existing rows design §8 lists (N108-10/11/12/15/16, N126-M02, J292, P795/796/801, C7-304/305; leave N51-3C2-03/13) and the new rows (the cap, the allowance term, the packet term, (a)'s minimum, the Mock's `+ w`, the fake's `+ wait`, the harness's resume field), each with a token anchor and its killing test.
- Every `design/` text (07 RM-17, 09 MR-3/MR-21, 18 UR-17 and others), schema doc, Python docstring and KL the change makes false.
- Sub-steps, if any, each leaving the tree green.
- Open questions at the end (anything the design leaves to you, with your recommendation).

Report in Japanese, under 30 lines: the plan's path, the sub-step split, choices settled, sequences added, open questions.

---- brief-b.md

# overflow_restart (RM-17 = G + w) — phase B: implementation

Main tree `~/local_work/Ez-SDRv4`, branch `work/ovr` (created by the orchestrator from main after 8b-5 landed; its start commit 6d74c52f is the `--base` for `rules.py`). Never touch `~/local_work/Ez-SDRv4-n73` (lane 2) or `v3/`. No commits, pushes or rebases (the orchestrator commits each sub-step after its review). `cargo fmt --all` before each report; build output outside the tree (the tree's `.cargo/config.toml` sets it); temp files on /tmp; `PYTHONDONTWRITEBYTECODE=1`; kill by PID only; never run `mutate.py` or apply a mutant in a tree.

**Risk: risky** (a deadline and the fake/hardware boundary). The design is settled (brief.md's "decided design", decisions.md O1–O8 and P11); do not reopen it. The test plan is `test-plan.md` v3 here: implement it as written, including its v2/v3 change tables and every row of `plan-dispositions.md` and `recheck-dispositions.md` (Q1–Q7 are yours to fold in as failing-first tests). Extend the plan (append a "phase B additions" section to test-plan.md) for every state or failure path the code adds.

Sub-steps as plan §2: **A1, A2, A3, A4, in that order, one per run.** After each you report and stop; the orchestrator runs the sub-step review (Opus + Terra) and commits, then sends the next. This run: **A1 only.**

Rules that bind every sub-step:
- Failing-first: write each new test of the sub-step first and record (a short log in `a1-failfirst.txt`) that it fails on the unchanged code, then implement.
- Note 51: no test's verdict depends on when a thread runs; bounded waits use the existing helper with the `EZSDR-INFRA:` marker; repeats are not a bound. Timing-dependent new tests: 20 repeats.
- One definition of w (`ezsdr_radio::x3xx`), integer arithmetic, the ceiling conversion for `recv_timeout` (T22).
- Mutation rows: plan §7's rows for the sub-step, edited into `plan/maintenance/tools/mutations.json` in its existing 1-space format (never rewrite the file wholesale), token anchors for Rust; each names its killer test. Do not run rows. `python3 plan/maintenance/tools/rules.py --base <start commit>` must pass.
- Every hardware `#[ignore]` test whose expectation moves gets the audit-table line (plan §6: test, expectation, still right / fixed / cannot tell) and its FakeDevice rehearsal (plan §5).
- `design/` text the sub-step makes false is changed in the same sub-step, in rule format (one topic, `*Test:*` line); KNOWN_LIMITATIONS.md is the orchestrator's — list what it must say instead.
- Run the crates the sub-step touches, then `cargo test --workspace` and save its output to `/tmp/ovr-<substep>-workspace.txt`; clippy on the touched crates.

Self-review is waived (the Opus + Terra sub-step review follows). Report in Japanese, under 35 lines: files, tests (name → plan id) with counts, failing-first evidence, rows (id → killer), audit-table lines, text changed, KL items, deviations from the plan with reasons, open questions.

---- brief-b-a2.md

# overflow_restart — phase B, sub-step A2 (the bound in both models)

Everything in brief-b.md applies; this run is **A2 only** (test-plan.md §2 "A2", with every test and row the plan assigns to A2, and the parts of Q1–Q7 that land in A2). A1 is committed on work/ovr (0501fe73, bf938dd7, f4b3b438): read `git diff 6d74c52f..HEAD` first, and review-a1-dispositions.md here for what changed against the plan in A1 (S9's recorded-packet read and its rehearsals already moved into A1; T6's new name; the rows OVR-23..26). `rules.py --base 6d74c52f --renames a1-renames.txt` (append any A2 rename to that file). Use the single x3xx function for w everywhere (no private formula; T23's Mock clause lands here). The plan's literal values for the fake restart at G + w (e.g. Q2's 138.000 ms window for packet 1 000 at 1 MS/s, which A1 asserted as 134 ms because the fake still restarted at G) now apply: update the A1 rehearsals whose values move, and list each in the audit table.

The full mutation lists are running remotely on A1's commit; do not touch `plan/maintenance/tools/remote/`. Failing-first log: `a2-failfirst.txt` here. Report in Japanese, under 35 lines, as brief-b.md says.

---- brief-b-a3.md

# overflow_restart — phase B, sub-step A3 (tools and records)

Everything in brief-b.md applies; this run is **A3 only** (test-plan.md §2 "A3", with every test and row the plan assigns to A3, and the parts of Q1–Q7 that land in A3). A1 and A2 are committed on work/ovr (A1: 0501fe73, bf938dd7, f4b3b438; A2: c5f43402, cb06d0fb): read `git diff 6d74c52f..HEAD` first, and review-a1-dispositions.md and review-a2-dispositions.md here, and test-plan.md §10–§11 (the implementers' additions and audit tables), for what already moved against the plan (S9's recorded-packet read, `s9_judge`, its boundary test and rehearsals are in A1; the fake restarts at G + w since A2). `rules.py --base 6d74c52f --renames a1-renames.txt` (append any A3 rename there).

A3 in short (plan §2): both callers of `extract_overflow_trial` read the resume instant and the recorded packet and block (T18, T18c: a recorded 0 differs from a missing row → Incomplete); the S4 per-cell bound and line (T17, T17b); the record's value less w (T15, T15b, T15c; a Manifest from a completed FakeDevice Run, Q3); T16 (fake Run: the resume moves by the stall) as OVR-11's killer, and OVR-11 itself; S9 plans on the fake through `fake_restart_after_ns(rate_hz, packet)` = G + w, T5c, and an `S9_NO_PACKET` end-to-end case if A1's unit test does not already reach it through a Run; T23's S4, record and S9 clauses; UR-34 text and `plan/phase8/bench.md`'s S4 runbook (it still names the first-sample estimate and 140 ms). Every `#[ignore]` hardware test whose expectation moves gets its audit-table line and a FakeDevice rehearsal booking both sides of the boundary (AGENTS §9 "Hardware tests and bench values"); timing-dependent cells carry the note-51 `EZSDR-INFRA:` marker.

The full mutation lists may still be running remotely on A2's commit; do not touch `plan/maintenance/tools/remote/`. Failing-first log: `a3-failfirst.txt` here. Run the workspace tests after your last edit (`/tmp/ovr-a3-workspace.txt`). Report in Japanese, under 35 lines, as brief-b.md says.

---- brief-b-a4.md

# overflow_restart — phase B, sub-step A4 (documents)

Everything in brief-b.md applies; this run is **A4 only** (test-plan.md §2 "A4" and §8): the `crates/ezsdr-radio/src/lib.rs` field comment of `overflow_restart_gap_ns` and the regenerated `schemas/radio/envelope.v1.json` together (`EZSDR_UPDATE_SCHEMAS=1` on the `ezsdr-radio` `radio_model` test; `schema_freeze` green); `python/tests/test_easy_api.py` docstring (run the Python suite: `PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` = the server binary built from this tree); the one-line correction notes on `bench/2026-12-02-4b/README.md` and `plan/phase8/bench-results.md` (the 2026-12-02 overflow values were counted from the first sample, not the resume — see design §7a and A3's tools); Vision §13 (keep its reasons, end in its `Normative:` line; the index's revision history row); the spec 07 test-table row; the Changes rows of every spec A1–A4 touched if any is missing; any other `design/`, schema doc, or docstring §8 lists that A1–A3 left false (search for "140 ms", "one block", `overflow_restart_gap_ns` and the old test names). **Do not edit KNOWN_LIMITATIONS.md** (KL-15 is the orchestrator's). No versions, no SCHEMA_CHANGELOG entry. `rules.py --base 6d74c52f --renames a1-renames.txt` must pass. Run the workspace tests after your last edit (`/tmp/ovr-a4-workspace.txt`). Report in Japanese, under 20 lines: files and what each now says, anything in §8 not done with the reason.
