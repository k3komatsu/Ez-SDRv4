# Phase 10 stage D2 — SampleClock owner and OMITTED (brief, launch 1: test plan only)

Worktree `~/local_work/Ez-SDRv4-p10`, branch `work/p10` (stages B … D1 committed locally, HEAD a527fd88). **Risky** (Stream Contract: a new flag bit and gap cause with a precedence rule; clock identity: a SampleClock owned by a component port; a lifecycle: ending an output clock and starting a new one on the data thread). AGENTS §9 steps 1–8: this launch writes the test plan only; Sol reviews it. Code comes after lane 1's #74 lands (D2 changes `schemas/server/reply_frame.v1.json` and the Python client, which #74 also touches), so **no tree edits in this launch**.

## Decided (do not reopen)
- `plan/phase10/00-overview.md` P10-5 and the D2 row; `plan/phase10/01-design.md` Q8 (SampleClock owner typed: `Stream(ResourceId)` for a Provider stream, `Port { component, port }` for a component out port declared by its Executor; TM-13a widened; the Provider API `declare_sample_clock(stream: ResourceId, …)` unchanged, one declaration added for Executors; `SampleClockRecord` keeps `stream` for Provider clocks and carries `port` for component clocks, an enum in the type, Provider JSON unchanged) and the owner log at its end (2026-12-05 entries on P10-5, B2's loss-dominates rule, and the owner's (a)/(b) on CaptureGap and gated-output captures).
- `plan/phase10/reviews/fable-design.md` B2 (OMITTED: a new `BlockFlags` bit from the reserved 8–15; implies GAP_BEFORE; Rx-only; a producer sets it only when the whole jump is deliberate and no input gap flag arrived inside it, otherwise it forwards the loss qualifier; SC-31 yields `Omitted` only for OMITTED alone with `lost == jump` and `link_dropped == 0`; loss dominates and is overstated, never hidden; SC-10/13/20b/30/31 text) and M5 (a component SampleClock hangs off a Root with an integer root-tick origin, registered before the first block; the output origin is the image of the input clock's origin; a new input domain ends the output clock and starts a new one on the data thread; after an input gap the output's `lost` is in output ticks on the output grid).
- Owner (2026-12-05): an all-`Omitted` capture still raises `CaptureGap` (its text names Omitted and points to pieces); Python's `pieces` accepts the new cause.
- D1 (committed): PDUs (`ezsdr.pdu.bytes`) carry no time arithmetic; SC-33's generic refusal of gap and burst flags outside `ezsdr.stream.*` stands — decide how OMITTED fits it (it is a gap qualifier, so a PDU can never carry it).

## Sequences the plan must cover (each: test, assertion, how it observes, the wrong implementation it fails)
Fable's test sequences 3–7 (`fable-design.md` "Test sequences"), with expected results as listed there:
3. Gate closed across an input `RESTARTED` → the output gap is `OverflowRestart`, not `Omitted`.
4. Gated output, drop link, one block dropped → the cause is not `Omitted`; `link_dropped` is 1.
5. Gate opens at sample k on a fresh clock → the first block has `GAP_BEFORE` and OMITTED, `lost = k`, `first` at the origin.
6. Decimate by 2; input gap of 101 samples → output `lost` equals the output jump; no `TimeOverlap`.
7. Input clock changes under a decimator → old output clock ended; new one registered before its first block; the capture has two maps.
And:
8. A component SampleClock's record in the Manifest (`port`, its Root, origin) and a Provider clock's record unchanged byte for byte (schema regeneration, `schema_freeze`).
9. OMITTED on a Tx block, on a block without GAP_BEFORE, and on a PDU: where each is refused (SampleBlock::new or another check) and what the Run sees.
10. A capture of a gated output in Python: `CaptureGap` names Omitted; `pieces` returns the pieces with the cause (the owner's (a) and (b)); a Python 3.9 run as handoff §5 says.
11. Determinism: the same gated/decimating Spec in Simulation twice gives identical continuity maps and Actions (NX-9).
For each, state the hardware or UHD behaviour relied on (VERIFIED/INFERRED) — likely none beyond the FakeDevice's and Simulation's.

## Deliverable
Write `~/.cache/ezsdr-fixes/2026-12-06-p10d2/test-plan.md`: §0 facts with path:line (VERIFIED/INFERRED) — every place that derives a gap cause, unions flags into a carry, builds continuity, registers or ends a SampleClock, and every reader of `SampleClockRecord` (Rust, schemas, Python); §1 open decisions with one recommendation each and rejected alternatives (mark any that is user-visible, for the owner); §2 sub-steps, each leaving the tree green; §3 the spec text each sub-step makes true or false (design/01 TM-13a/13b, design/02 SC-10/13/20b/30/31 and the flag table, design/16 EA-17a/17c, Vision parts as needed, KL entries) — the files lane 1 owns until #74 lands are design/02, the Vision parts, the Vision index and KNOWN_LIMITATIONS: list their text for the orchestrator; §4 the tests per sequence; §5 mutation rows (Rust token anchors, named killer tests; exact substrings for Python). No code. Read first: the files above, `design/01-time-model.md` (TM-13a/13b), `design/02-stream-contract.md` (SC-10…SC-14, SC-20a/b, SC-21, SC-30, SC-31, SC-33, SC-34), `design/16-easy-api.md` (EA-17a/17c), `crates/ezsdr-kernel/src/time/domain.rs`, `crates/ezsdr-kernel/src/stream/` (block.rs, link.rs, continuity.rs), `crates/ezsdr-exec-native/src`, `crates/ezsdr-sink-capture/src`, `python/ezsdr/session.py`, and D1's plan `~/.cache/ezsdr-fixes/2026-12-06-p10d1/test-plan.md` for the form. Kill processes by PID only; nothing under nohup; no builds needed (if you probe, copy the tree to /tmp with `rsync -a --no-times --exclude .cargo --exclude .git` and delete it after). Report the plan's path and the open decisions, then stop.

## Launch 2 (2026-12-06): revision 2 of the test plan
Revision 1 was reviewed by Sol (`sol-plan-review.md`) and Neon (`neon-plan-review.md`); dispositions in `plan-dispositions.md`: **every finding of both is adopted**. Write revision 2 of `test-plan.md` in place (a short "Revision 2" note at the top listing each finding → what changed), still no code and no tree edits. In particular:
- The loss-dominates rule covers loss on the gate's **input link** (a non-empty `DropCarry`, a plain GAP_BEFORE, an unflagged jump), not only input gap flags: SC-13's text, the reference gate and tests (Sol M1, Neon M2).
- Every mutation row's killer must actually fail under it; re-derive PD2-04, PD2-07, PD2-12, PD2-13, PD2-17 and the T1c claim as the reviews show, with the held-carry case.
- Clock ends: a convention for an end instant when the ratio is not an integer (Sol M3), the same-rate replacement and a first Y block that emits nothing, the spy order; state what the Manifest records (owner-visible: mark it).
- OD1: a strict schema that says exactly one owner (a private wire enum, `oneOf`), with valid and malformed documents through both the decoder and the schema; probe the serde/schemars form in a /tmp copy before fixing the choice.
- T5e: a timed capture at the origin; assertions in output-clock ticks, with root instants checked separately.
- OD7: the Omitted clause on every refusal reason of `_hides`, never when a channel gap or invalid stretch is present; a `Rx.result`/`RunResult.capture` test that no `read` is sent; leave the wording itself for the owner (mark it).
- SC-9 (Sol M8): decide how a clock registration on the data thread meets SC-9 (prepared storage, or a bounded transition exception stated in the rule) with a recommendation and its test.
- Sub-steps green: re-anchor J123/T04 where the change lands; feature-enabled build for the UHD bench reader; `uhd_d2` in S3; hd_14/ea_06 schema_freeze and ov_23b's count where they change; spec citations in the sub-step that adds their tests.
- T7b on Simulation via stop/start of the receive stream (no rate update class exists); the Neon and Sol minors as listed.
- OD8: D2 keeps EA-17a's behaviour; record that the owner's timeout-cancel and outstanding-requests sequence are stage F's.
Report: the revision note, the decisions still open (owner-visible ones marked), the probe's result; then stop.

## Launch 3 (2026-12-06): revision 3 of the test plan (final; no further re-check)
Revision 2 was re-checked by Opus (`opus-recheck.md`) and Neon (`neon-recheck.md`); every finding of both is adopted (`plan-dispositions.md`, last section). Write revision 3 in place with a "Revision 3" note mapping each finding → change. In particular: make PD2-21/22 killable (a qualified evicted block, or test each check alone through the gate's decision function, or drop a check proven redundant — say which); the upstream-OMITTED rule (passes through as omission only with no loss qualifier, an empty carry and `lost == Some(jump)`, else loss) consistently in OD4, S3, SC-13's text and T6e, with the negative case; T5e on two Sinks (or two Runs); T8b's evaluator recursing through `type`/`$ref`/nested objects so its acceptance equals the decoder's on every fixture (or drop the equality claim to the fixtures it can decide); PD2-P4 retargeted; PD2-11 rewritten or replaced; wire names kept out of published schemas; OD13 covering the Provider precedent; P21 re-anchored in S4 with `rules.py --base` in S2–S4; T11a's evidence from delivered events and artifacts; OD7's valid-length check; T7a(c) with an exact end; S2's rule-ID doc check.
Two design points: (1) **OD6 at stop** — assume, pending the owner, that a component output clock is also ended when the component stops (same end rule: the input clock's `ended_at` if set, else the last consumed sample's end rounded up), and that T7b asserts it; (2) **a drop carried at a domain change or at stop** (Opus M4): recommend how the component reports it (e.g. a zero-length trailing gap on the old map, a leading gap on the new one, or a stated KL with `links[].drops` as the record), with rejected alternatives and whether it is user-visible; add its test. Report the note and these two recommendations; then stop.

## Launch 4 (2026-12-07): sub-step S1, code
#74 has landed. `work/p10` is now `0f4e88f2` (= origin/main: B–D1 squashed as 9e611469, #74 as 3007730a); the plan was written against a527fd88, so **re-verify every `path:line` of §0 you rely on against the current tree** (#74 changed `python/ezsdr/session.py`, `schemas/server/reply_frame.v1.json`, the Sink and the UHD Module) and note each that moved in the report. Step start commit for `rules.py --base` and the gate: `0f4e88f2`. No other lane edits the tree now, so the §3 rows of your sub-step are yours, **including** `design/02-stream-contract.md`, `design/vision/*` and `KNOWN_LIMITATIONS.md` (the Vision index's revision row is the orchestrator's at landing; list it in the report).

Implement **S1 only** (test-plan.md §2 S1, Revision 3, with the owner's decisions in `plan-dispositions.md`): failing-first where a test can fail before the code. A failing-first check never edits the worktree to fake a state: run it in a copy outside (`rsync -a --no-times --exclude .cargo --exclude .git <worktree>/ /tmp/<copy>/`, then rdev from that copy, delete the copy after), or simply write the test before the code. Add S1's mutation rows (plan §5, J123/T04 re-anchored, PD2-01…PD2-08) to `plan/maintenance/tools/mutations.json` with their killers named; do not run them; never run `mutate.py`; never apply a mutant to the tree. The audit table of the existing tests S1 changes (test, expectation, still right / fixed / cannot tell).
Commands, foreground, builds and tests only through `python3 plan/maintenance/tools/remote/rdev.py -- cargo …` (nothing heavy on this PC): `cargo fmt --all`; the S1 "Green" list; `cargo test --workspace`; `cargo clippy` on the touched crates with `-D warnings`; locally `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 0f4e88f2` (allow it ~10 minutes). Nothing under nohup; kill by PID only; test temp files on /tmp. Do not commit. Self-review is waived (the orchestrator runs the sub-step review).
Report (into `~/.cache/ezsdr-fixes/2026-12-06-p10d2/s1-report.md`, and a short summary as your final message): files changed; tests added (name → plan id) and which failed first; rows added/re-anchored; command results with counts; the audit table; moved `path:line`s; anything in the plan you changed or could not do, with the reason. Then stop.

## Launch 5 (2026-12-07): sub-step S2, code
S1 is committed on work/p10 (see `git log`). Launch 4's rules hold (re-verify §0's `path:line`s you rely on; the §3 rows of S2 are yours; failing-first checks only in a copy outside the worktree or by writing the test first; rows added with killers, not run). Implement **S2 only** (test-plan.md §2 S2, Revision 3): the typed SampleClock owner, OD1's probed wire form (first action: re-run the OD1 probe in a /tmp copy as §2 S2 says and compare its schema to the committed one; T8a's golden committed green on the unchanged tree first), `declare_port_clock` beside the unchanged `declare_sample_clock` through one private path, every reader of F16 (including the `uhd`-feature ones), the `ov_23` allow-list and `kernel_surface.rs`'s count, `python/ezsdr/session.py`'s clock reader, the schemas, and tests T8a–T8f and T10c. #74 changed `session.py` and `reply_frame.v1.json`: read their current form.
Commands, foreground, through rdev: `cargo fmt --all`; the S2 "Green" list in full (workspace tests, the feature-enabled `uhd` clippy and `--no-run` builds, the schema freezes, `ov_23*`, the Python suites on 3.14 and the 3.9 container as `gate.py` runs them); locally `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 0f4e88f2`. Do not commit; self-review waived. Report into `s2-report.md` as for S1 (files, tests → plan ids and which failed first, rows, command results with counts, the OD1 probe's result, moved `path:line`s, deviations with reasons), then stop.

## Launch 6 (2026-12-07): sub-step S3, code
S1 and S2 are committed on work/p10 (`git log`). Launch 4's rules hold (re-verify §0's `path:line`s you rely on; §3 rows of S3 are yours, including design/02, design/01 TM-13f, design/16, the Vision parts and KNOWN_LIMITATIONS — the KL entry OD14 asks for; failing-first checks only in a copy outside the worktree or by writing the test first; rows added with killers, not run). Implement **S3 only** (test-plan.md §2 S3, Revision 3, with the owner's OD6, OD6-at-stop and OD14 decisions in plan-dispositions.md): the test-only reference producers in `crates/ezsdr-acceptance/src/stream_clock.rs` (scripted source, gate, decimator, the shared `GapAccumulator`), the Kernel/Executor code M5 needs (a component output clock registered before its first block, ended at a domain change and at stop by OD6's rule, SC-9's chosen treatment of registration on the data thread, OD14's zero-extent gap on the new clock), and tests T3e, T5e, T6e, T7a–T7d, T9e, T11a, T11b, F22's first test. First actions as §2 S3 lists (confirm `Component::stop` on a normal Run end with the registry reachable; the MockRadio stop/start verbs). Since S2, test readers of clock records skip port clocks (`is_some_and`); keep that pattern. No test may rely on wall-clock time; tests whose verdict can depend on threads run 20 times.
Commands, foreground, through rdev: `cargo fmt --all`; the S3 "Green" list in full (including `--features uhd --test uhd_d2` and both clippy runs); `cargo test --workspace`; locally `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 0f4e88f2`. Do not commit; self-review waived. Report into `s3-report.md` as before (files, tests → plan ids and which failed first, rows, command results with counts and the 20-run repeats, moved `path:line`s, deviations with reasons, the KL text), then stop.

## Launch 7 (2026-12-07): sub-step S4, code
S1–S3 are committed on work/p10 (`git log`). Launch 4's rules hold (re-verify the `path:line`s you rely on; failing-first checks only in a copy outside the worktree or by writing the test first; rows added with killers, not run). Implement **S4 only** (test-plan.md §2 S4, Revision 3, OD7 in plan-dispositions.md): `_omitted_clause` and `_hides` in `python/ezsdr/session.py` per OD7 (one judgement; wording exactly `<reason> (every gap is Omitted: samples a component left out on purpose; Session.pieces() returns the delivered pieces)`, owner 2026-12-06), nothing in `pieces`; tests T10a and T10b (§4); rows PD2-P1, P2, P4, P4b, P4c, P5 (§5) with their killers; re-anchor P21 (same mutation); design/16 EA-17c per §3's S4 row (EA-17d unchanged). KL-55 is done (S3). Green: the Python suite on 3.14 (`~/.cache/ezsdr-venv`, `EZSDR_SERVER` built from this tree) and on 3.9 (container, handoff §5); `rules.py --base 0f4e88f2`. Self-review: waived (orchestrator: small Python sub-step; Opus + Neon review the sub-step). Report to s4-report.md (deviations, killers, command results), then stop.

## Launch 8 (2026-12-08): sub-step S5, closing
S1–S4 are committed on work/p10 (`git log`; S4 is 21bdcbde, the Omitted clause's wording the owner's). Implement **S5 only** (test-plan.md §2 S5): (1) walk test-plan.md §3 row by row (S1–S4, including the **O** rows) and the "Rules that become FALSE if not edited" paragraph: for each, report done / not needed (why) / missing, with `path:line` in the current worktree; fix what is missing, normative text only (DA-1: one topic, `*Test:*` line, history in the Changes table). Every test name a `*Test:*` line or §8/§7 table names must exist (`grep -rn 'fn <name>'`). (2) every row the test plan's §5 lists is in `mutations.json` (by id) with `old` matching once (`rules.py`); list any missing. (3) `rules.py --base 0f4e88f2` and `--self-test`; `cargo fmt --all`. Do not touch the Vision index row, handoff.md or `plan/phase10/00-overview.md` (the orchestrator's, at landing). Do not rebase. Launch 4's rules hold (worktree only, no commit, rdev for builds and tests, no mutate.py).
Report to `s5-report.md` in this directory: the §3 table with status and evidence, the rows check, what you changed, and anything left. Then stop.

---

## s1fix-brief

# D2 S1 fix round (2026-12-07; dispositions decided by the orchestrator)
Reviews: s1-opus.md (PASS, 3 minors), s1-neon.md (PASS, 2 minors). All adopted, except as noted. Worktree ~/local_work/Ez-SDRv4-p10, uncommitted S1 diff on top of 0f4e88f2. Same rules as Launch 4 (brief.md): no commit, no mutation runs, rdev for builds/tests, `cargo fmt --all`, `rules.py --base 0f4e88f2`.
1. Opus m1: the text that says a gap's `lost` is what the stream lost must also cover `Omitted` (samples a producer left out on purpose, not lost): design/02 SC-31 (~:276) and §4 (~:110), `crates/ezsdr-kernel/src/stream/continuity.rs` (~:14, ~:55), `crates/ezsdr-sink-capture/ezsdr.sigmf-ext.md` (~:23).
2. Opus m2 + Neon m2: design/02 — SC-33's `*Test:*` line names `sc_33_omitted_is_refused_outside_a_sample_stream`; SC-20b's `*Test:*` line names `sc_31_a_dropped_block_next_to_a_gate_is_never_omitted`; every new S1 test has its §8 row (incl. `sc_31_omitted_serializes_as_kind_omitted`, `sc_13_a_first_block_gap_without_lost_is_a_zero_extent_gap`, `sc_12_an_output_jump_in_output_ticks_is_not_a_time_overlap`, `sc_30_a_gap_that_removes_no_output_sample_is_no_gap`) and each is named on a `*Test:*` line of the rule it checks; the Changes row names SC-12 too.
3. Opus m3: remove duplicated coverage — T6c (duplicate of `sc_13_continuity_gap_flag_without_jump`) and T5c's two cases that `sc_13_a_first_block_gap_is_recorded` already covers (keep only its new case, merged into the existing test if that is cleaner). Keep T6b. Retarget any mutation row whose `filter`/killer names a removed test (grep mutations.json), and fix the spec citations of removed names.
4. Neon m1: design/10 HD-10 — do not break the existing `*Checked by …*` italic span; correct the parenthetical on `hd_10_an_omitted_gap_is_recorded_with_its_cause` to what the test does (a middle gap and a timed capture's leading gap; an own capture's leading gap is clipped, which `hd_10_clipping_a_leading_gap_leaves_no_orphan_qualifier` checks); cite `hd_15_an_omitted_gap_is_written_as_kind_omitted` on HD-15's line, not HD-10's; add a Changes row for D2 S1.
Not adopted / no change: the T3b PARTIAL_CHANNELS-on-a-full-mask note (the builder reads only flags; the constructor's derivation is covered by `sc_10_omitted_implies_gap_before`); the pre-existing three hand-written gap-qualifier sets (block.rs, sink lib.rs, link.rs) go to the Phase 8-end maintenance list.
Run: `cargo fmt --all`; `cargo test -p ezsdr-kernel -p ezsdr-sink-capture`; `rules.py --base 0f4e88f2`. Append a "Fix round" section to s1-report.md (each item → what changed, rows retargeted), then stop.

---

## s2fix-brief

# D2 S2 fix round (2026-12-07; dispositions decided by the orchestrator)
Reviews: s2-opus.md (PASS, 5 minors), s2-neon.md (PASS, 5 minors, notes). All adopted as below. Worktree ~/local_work/Ez-SDRv4-p10, uncommitted S2 diff on top of d5cb92e9. Same rules as Launch 5 (brief.md): no commit, no mutation runs, rdev for builds/tests, `cargo fmt --all`, `rules.py --base 0f4e88f2`.
1. Opus m1 = Neon m4: T8e2 (`kc_16_a_spec_time_ignores_component_clocks`) observes the resolved instant: the scheduled Stop fires at T0 + 50 (the stream's ratio), not T0 + 20.
2. Opus m2 = Neon m5: TM-13a's "The rules below apply to both" says which rules apply to a port clock and that its start and end are TM-13f's (S3); design/01 §8 gets rows for the new `time_model.rs` tests.
3. Opus m3: a malformed record's decode error names no private type: give the private untagged enum the serde name `SampleClockRecord` (or an equivalent that makes the message name the public record); a test asserts the message does not contain `Wire`.
4. Opus m4 = Neon m2: design/06 §12 tags `kc_15_a_component_clock_does_not_move_t0` with `(device_paced)`.
5. Neon m1: `SampleClockHandle`'s doc comment (domain.rs ~:252) names both declarations.
6. Neon m3: `tm_13a_the_published_schemas_name_no_private_wire_type` parses the JSON and checks `title` and every `$defs` key (and `definitions` if present) for `Wire`, as the plan says.
7. Neon note (adopted, because S3 puts port clocks into acceptance Runs): every test or support reader that does `.stream().unwrap()` inside a `find`/`filter`/`map` over clock records (e.g. `crates/ezsdr-acceptance/tests/hold/mod.rs:94`, `crates/ezsdr-radio-uhd/tests/common/measurement.rs:2007`; grep them all, the `uhd` feature included) skips a port clock instead (`is_some_and`, `and_then`).
8. Neon notes: drop T8b's duplicate of its loop's case 0 (time_model.rs ~:849); Python reads `(c.get("stream") or {}).get("path")` (re-anchor row PD2-P3 so it stays the same mutation and `rules.py` finds it once).
Opus m5 (the Vision index row for the §15 edit) is the orchestrator's at landing.
Run: `cargo fmt --all`; `cargo test -p ezsdr-kernel`; `cargo test -p ezsdr-acceptance`; the `uhd`-feature clippy and `--no-run` builds of the S2 green list; the Python suite on 3.14; `rules.py --base 0f4e88f2`. Append a "Fix round" section to s2-report.md (item → change, rows re-anchored, command results), then stop.

---

## s3fix-brief

# D2 S3 fix round (2026-12-07; dispositions decided by the orchestrator)
Reviews: s3-opus.md (FAIL: M1, m1–m8, n1–n5), s3-neon.md (FAIL: Major 1 = Opus M1, Major 2, minors 1–5, notes). Worktree ~/local_work/Ez-SDRv4-p10, uncommitted S3 diff on top of 818c12b5. Same rules as Launch 6 (brief.md): no commit, no mutation runs (rows added or re-anchored with their killers, not run), rdev for builds/tests, `cargo fmt --all`, `rules.py --base 0f4e88f2`. Read both reviews' sections cited below before editing.

## Major (re-checked after the fix)
1. **Opus M1 = Neon Major 1: a port clock's first block measures its jump from the clock's origin** (SC-13, SC-13a, OD14, brief sequence 5). In `Producer::follow` start the output at the origin (`expected_out: 0`, `expected_in: Some(0)`), so `decide` compares a first input block's `lost` with its index and the `(Some(_), None) => true` arm goes (Opus M1 sequence 3: `lost` 10 on a first block at 40 is 30 samples of loss, not an omission).
   - Failing first: write the Run-level case of Opus M1 sequence 1 (chained gate omission `(40, 60, GAP_BEFORE|OMITTED, lost 40)` into a decimator, D = 2, timed capture at the origin) and confirm it fails on the current code before changing `follow`. Expected: first output header `(20, 30, GAP_BEFORE|OMITTED, Some(20))`; `timed` artifact `first = 0`, one gap `(0, 20, Some(20), Omitted)`.
   - Add sequence 2 (late start: first input block `(14, len 10, GAP_BEFORE, lost 14)`, D = 2 → `GAP_BEFORE`, `lost 7`, a `Stream` gap `[0, 7)` in a capture from the origin) and a `decide` case for sequence 3 (first block at 40, `lost 10` → loss, not omission; `lost 40` with OMITTED → omission).
   - Re-cut T7a's index-14/5 case to the SC-13 expectation (unflagged first block at 14 → loss, `GAP_BEFORE`, `lost 7`).
   - Re-derive PD2-15, PD2-20, PD2-29 against the changed code and name killers that fail under each (PD2-15's `origin + first` needs a first block at a non-zero index in a test that checks the registered origin).
2. **Neon Major 2 + Opus m1, m2, m3: KL-55 and TM-13f state the unreported tail correctly.**
   - The boundary is the last block the component **publishes**, not the last it consumes (Neon's sequence: a drop carried on a block a closed gate consumes and discards, then the Run ends).
   - Pending loss that is not a link drop (a radio overrun inside a closed span, Run ends before reopening) is also in no capture; say so and name where it shows (the radio's own Manifest records).
   - "`lost` absent" only when the new clock's first block is at its origin; otherwise `lost` is the jump.
   - Workaround: a `block` link on a **radio** receive port does not prevent loss (RM-38: the Provider discards refused blocks at the source, `stats.rx_link_discarded_samples`, `ezsdr.LINK_BACKPRESSURE`, and the link must be the stream's only link). Advise a `block` link only between components; for a radio-fed component, name the radio-side records instead.
   - KL text is the owner's to approve: write it, keep it short (symptom, when, workaround, evidence, status), and copy the final KL-55 entry verbatim at the end of your report.

## Minors (no re-check unless the major's fix touches them)
3. Spec text (Neon minor 1, Opus m8, n1):
   - SC-13's "Every v4.0 producer … always knows `lost`" gets SC-13a's exception (or a pointer to it).
   - SC-33, SC-34, design/02 §9 and Vision RX 1 (design/vision/04 ~:277) list SC-13a beside SC-12, SC-13.
   - SC-12's domain-change sentence also names a new SampleClock of the same rate (TM-13f), as RS-40 does.
   - SC-9's parenthetical: a stream's first clock is declared at `prepare` (TM-13a) and registered at its first block (TM-13b); only a component, or a stream restart, declares on the data thread.
   - design/02 Changes row says SC-13a; the S3 Changes rows in design/01, 02, 04 go after the S1/S2 rows.
   - TM-13f: replace "A port clock is never the target of a transmit" with a pointer to KC-24 step 7; add one clause that a decimated port clock's `ended_at` (OD6) can precede the root image of its last output block's end.
4. T11b (Opus m6 = Neon minor 2): read `links[].drops` on **both** `drop_oldest` links (`radio → gate` and `gate → rec`) and send any nonzero count to `lost_capture` (`EZSDR-INFRA:`); assert `capture.continuity[0].domain` is the port clock's and the port record's `ended_at` is set.
5. T7b (Opus m4 = Neon minor 3): arrange the first segment's stop on an odd sample count (test-plan.md T7b) and assert the second port record's `ended_at` **equals** the Provider's second `ended_at` when set, else the exact recomputed rounded-up end.
6. Reference producers (Neon minor 4, Opus m5, n2):
   - `Source::stop` ends its last port clock (OD6-at-stop: every clock closed at Run end); the Runs that omit `{"op":"end"}` then record `ended_at`.
   - Refuse an inverted closed window (`closed_from > closed_to`) at `prepare`.
   - `end_instant`: `checked_add(1)` as the Kernel's sites do.
   - `end_live` marks a clock ended only when it recorded an end (or returns the error).
   - `stream_clock.rs`'s header comment: the per-block allocation is not the model for product code (SC-9's pool rule).
7. Leftovers (Neon minor 5): remove `Producer::output_domain` and `GapAccumulator::lost` if still callerless after the fix; drop the unused responder component from `uhd_d2.rs`.

## Not adopted
- Neon note 4 (T5e/T6e/T7a shapes differ from the plan's letter): the behaviour is covered (Executor wiring by T7b–T7d, T11a, T11b).
- Neon note 2 (`register_sample_clock`'s three lock takes): pre-existing, not S3's; to the Phase 8-end maintenance list.
- Opus m7 (PD2-19/19b not made): recorded by the orchestrator in the dispositions; no row.

Run: `cargo fmt --all`; `cargo test -p ezsdr-acceptance` (stream_clock and uhd_d2 20 runs each, since threads); `cargo test -p ezsdr-kernel`; the workspace once; `rules.py --base 0f4e88f2`. Append a "Fix round" section to s3-report.md (item → change, failing-first evidence for item 1, rows re-anchored with killers, command results, the KL-55 text), then stop.

---

## s3fix2-brief

# D2 S3 fix round 2 (2026-12-07; decided by the orchestrator)
Re-checks: s3fix-opus.md (FAIL), s3fix-neon.md (FAIL). Both: the original major is closed; both find the same new major, confirmed by the mutation run (s3fix-mut: 168/169, PD2-29 survived). Same rules as Launch 6 / s3fix-brief.md (worktree ~/local_work/Ez-SDRv4-p10, no commit, no mutation runs, rdev, `cargo fmt --all`, `rules.py --base 0f4e88f2`).
1. **PD2-29 survives** (both re-checks, the run). Give T7a's `v` case a first block that tells `expected_in == 0` from the previous domain's: `(15, 10, G|OM, Some(15))` expecting `(8, G|OM, Some(8))`, and `(16, 10, G|OM, Some(1))` expecting loss `(8, G, Some(8))` (s3fix-neon.md M1). Name the killer in the row; check by reasoning that the mutant now fails it.
2. **KL-55** (Opus, Neon minor 1). The owner approved the previous text; change only what is wrong, the owner sees it again:
   - A radio overrun raises `radio.RX_OVERFLOW`, which under the default reaction marks every open capture (RS-30): name it in Symptom and Workaround and drop "only" for that case.
   - "When": loss pending when an **input stream** ends is not lost; it is carried to the first published block of the next input clock (TM-13f). Only the component's stop (the Run's end) leaves it unreported.
   - "that block carries `GAP_BEFORE`" → the new clock's first **published** block (a gate may be closed over its start).
   - Keep `Status: Ceiling (owner, OD14, 2026-12-07).`
3. Spec bookkeeping: SC-13a's and TM-13f's `*Test:*` lines name `sc_13_a_port_clocks_first_block_measures_its_jump_from_the_origin`; design/02's S3 Changes row lists every rule S3 changed (SC-9, SC-12, SC-13, SC-13a, SC-33, SC-34, §9); design/01 §9's Vision-coverage line for §15 names TM-13f.
4. T7d: one comment line saying its expected end relies on the Executor stopping components in name order (`prod` before `src`, exec-native's BTreeMap).
The Vision index row is the orchestrator's at landing.
Run: `cargo fmt --all`; `cargo test -p ezsdr-acceptance --test stream_clock` (20 runs); `rules.py --base 0f4e88f2`. Append "Fix round 2" to s3-report.md with the final KL-55 entry verbatim, then stop.

---

## s4fix-brief

# D2 S4 fix round (2026-12-08; decided by the orchestrator)
Reviews: s4-opus.md (PASS, m1–m5, notes), s4-neon.md (PASS, 4 minors, notes). Mutation: S4 impact rows 229/229. Same rules as Launch 7 (brief.md). The clause's wording waits for the owner (Opus m2): do NOT change the clause text in this round.
1. Opus m4 = Neon m1: the before-read test drives a real `Session` over a mocked connection that records every op (as `Pieces.session` does), asserts no `read` op before the refusal, then calls `pieces(e.artifact)` on the refused artifact and checks it sends the reads and returns the bytes (test-plan T10a's last clause). Keep PD2-P5's killer.
2. Opus m3 = Neon m2: the "omitted and a channel gap" negative removes the channel-gap samples from that channel's `valid` (what a real builder produces); the hand-built tiling fixture stays as PD2-P4b's defence case.
3. Neon m4: a gap with no `cause` (and `cause: None`) is a negative case asserting today's exact text.
4. Opus m1 + notes: EA-17e says what the code checks (valid lengths add up to the map minus its gaps), not "tile"; EA-17e's `samples` wording matches the code (`samples` judges and sends no read); `_omitted_clause`'s docstring and the row names say EA-17e.
5. Opus m5 = Neon m3: design/16 Changes row for EA-17c and EA-17e.
Not adopted: Neon note 3 (`size_bytes` helper; harmless, `_whole_capture` raises first); KL-21's evidence (stage F, OD8).
Run: the Python suite on 3.14 and 3.9 (through rdev is fine); `rules.py --base 0f4e88f2`. Append "Fix round" to s4-report.md, then stop.

---

## codefix-brief

# Phase 10 D2 — code review fix round (2026-12-08; decided by the orchestrator)
Reviews of `651f7dbf..8cb1e3c4`: Sol `sol-code-review.md` FAIL (2 majors, 3 minors), Neon `neon-code-review.md` PASS (4 minors). Full lists before review: 4743/4744 (G09 known). Launch 4's rules hold (worktree only, no commit, no mutate.py; builds and tests locally in the worktree with CARGO_INCREMENTAL=0; no `cargo test --workspace`).

Principle (owner-approved, Fable B2, do not reopen): **loss dominates and is overstated, never hidden.** A gap a drop may have touched is never `Omitted`.

## Majors (both adopted; mech:pending-provenance-collapsed — say so in the report)
1. **Sol M1: a drop at a clock replacement is charged only to the old map, and the new map's first gap can read `Omitted`.** Sequence (failing test first): capture records X[0:10]; the component replaces X by a same-rate Y; publishes Y[0:10], then Y[20:30] with GAP_BEFORE|OMITTED lost=10; the Sink's feed is capacity-1 DropOldest so Y[0:10] is evicted and its carry rides on Y[20:30]. Today: X gets a trailing LinkDrop, Y's map shows `Omitted` with `link_dropped` 0. Rule: at a `DomainChanged`/`ChannelsChanged` rollover a non-empty carry cannot be placed on one clock: it stays with the outgoing map (SC-30c, unchanged) **and** the incoming map's gap before its first block counts it too (its cause is derived with the carry's flags and dropped count, so never `Omitted`); when the incoming first block has no gap before it, the carry stays with the outgoing map only. Overstated `link_dropped` across the two maps is accepted by the principle. Amend SC-30c (or SC-30b) and HD-10's rollover sentence (`design/10:51`), normative only, with Test lines and a Changes row.
2. **Sol M2: a timed capture discards a carry that can belong inside its window.** Sequence (failing test first): queue capture(at = Y:0, n = 10); publish Y[0:10], then Y[20:30] with GAP_BEFORE|OMITTED lost=10; capacity-1 DropOldest evicts Y[0:10]. Today the capture has not started, `process_block` discards the carry (`crates/ezsdr-sink-capture/src/lib.rs:267`), the clipped leading gap `[10,20)` reads `Omitted`, `[0,10)` and its drop vanish, and Python adds the Omitted clause. Rule: the carry received with the block a capture starts in is kept when the capture keeps a leading gap (`clip_leading_gap` leaves `inside > 0`: a timed capture whose `at` precedes the block); that gap counts it, so it is not `Omitted` and records the drop. An untimed capture (and a timed one starting inside the block) still discards it (`hd_10_a_carry_before_a_capture_is_discarded` stays green). Amend HD-10 (`design/10:51` and its carry sentence) and HD-10's Test line.
Maintainability: decide where a received carry goes in **one** place of the Sink (the start-of-capture discard, the rollover, the Stop's take) rather than three independent branches, if that is a small change; otherwise say why not.

## Minors
3. Sol m1 (adopted): the reference gate and decimator (`crates/ezsdr-acceptance/src/stream_clock.rs:275`) keep channel 0's validity of a one-channel input; any other shape is refused explicitly. Test: an input block with an empty validity mask comes out invalid.
4. Sol m2 (rejected, decided by the orchestrator): the reference producer's explicit failure on a full `Block` link follows D1's detector precedent, and its receive loop is a test fixture fed by finite input (T11b). Note it in a one-line comment at the loop.
5. Sol m3 + Neon 3 (adopted): narrow PD2-31's name to what it mutates; add a row for `ceil_div`'s rounding (killer `sc_13_a_decimator_counts_lost_on_its_output_grid`).
6. Neon 1 (adopted): a negative test that a gapless partial capture and a two-clock capture get no Omitted clause (`assertEqual` on the whole message), and a mixed-cause two-map case; a Python row that drops `not gaps or`.
7. Neon 2 (adopted): `Producer::emit` keeps a non-empty accumulated carry across a contiguous block while the gate is closed (the loss reaches the next output gap; failing test first through `Producer::consume`); `end_instant`'s error on a domain's first block is returned, not swallowed, so `stop()` cannot leave a registered port clock open.
8. Neon 4 (adopted): `PortWire.ended_at` and `ArtifactRef.continuity` doc comments name TM-13f and RS-40; regenerate the schemas (`schema_freeze` green).

Rows: one per major killed by its new test; re-anchor what moves. Run the sink-capture, kernel stream and acceptance stream_clock tests, the Python suite (3.14 locally), clippy on touched crates, `cargo fmt --all`, `rules.py --base 651f7dbf`. Report to `codefix-report.md` in this directory (each item: done / rejected with reason, tests that failed first, rows), then stop.

---

## codefix2-brief

# Phase 10 D2 — code fix round 2 (2026-12-08; decided by the orchestrator)
Re-checks of fix round 1: Opus `codefix-opus.md` FAIL (A, B, C; minors 1–5), Neon `codefix-neon.md` FAIL (1 = Opus C, 2 = Opus minor 1, 3 = Opus B; minors 1–4). Full lists on fix round 1: 4748/4751 — N73S3-14 BASELINE FAILED (the server's schema freeze, = C), PD2-37 survived (= Opus minor 1), G09 known. Same rules as codefix-brief.md (and the same principle: a gap a drop may have touched is never `Omitted`).

1. **Opus A (adopted): the start-of-capture predicate drops `GAP_BEFORE`.** A capture that starts in a block keeps that block's carry whenever its window begins before the block (`leading_gap_inside(..) > 0`, i.e. a timed capture whose `at` precedes the block's first sample), whether or not the block carries `GAP_BEFORE`; the carry is then recorded as SC-30b says for a first block (a zero-extent gap at that block, never `Omitted`). Untimed captures and timed ones starting at or inside the block still discard it. Failing test first: Opus's sequence (capture(at=Y:0, n=20); Y[0:10] evicted by a flagless Y[10:20]; then Y[30:40] GAP_BEFORE|OMITTED lost=10 → today one `Omitted` gap, `link_dropped` 0). Decided by the orchestrator: `hd_10_a_carry_before_a_capture_is_discarded` (at 54, the block at 58, the dropped block [54,58) inside the window) now **keeps** the drop; move its discard case to `at` 58 (the block's first sample) and add the at-54 case as a keep. Listed for the owner at landing (a timed capture now records a drop just inside its window). Retarget T24 and fix its name.
2. **Opus B = Neon 3 (adopted): the contract-change path does not consume the start carry.** When a capture finishes on a contract change, it gets the carry as today **and** `carry_pending` stays as it was, so a capture starting in the same block applies the rule of item 1 to it. Failing test first: Neon 3's sequence (capture 1 cf32 on X; timed capture 2 at Y:0; sc16 Y[0:10] evicted by Y[20:30] GAP_BEFORE|OMITTED lost=10 → today capture 2 reads `Omitted`, link_dropped 0).
3. **Opus C = Neon 1 (adopted):** regenerate the server's and the sink vocabulary's schemas (`EZSDR_UPDATE_SCHEMAS`), so `ea_06_schema_freeze` and `hd_14_schema_freeze` pass; run both.
4. **Opus minor 1 = Neon 2 (adopted):** PD2-37's killer gives the two-channel block a one-channel-shaped mask (0b01) or asserts the refusal's text, so the mutant fails it.
5. **Opus minor 2 = Neon minor 1 (adopted, simpler form):** drop the rollover's `GAP_BEFORE` condition: at a `DomainChanged`/`ChannelsChanged` rollover a non-empty carry stays with the outgoing map and is also pushed with the incoming map's first block (SC-30b records it there whether or not that block has a gap). A test for a rollover onto a flagless block, and one for `ChannelsChanged` with a carry. Amend SC-30c's added clause accordingly (no "so"; a rule, not a reason — Opus minor 5, Neon minor 4) and HD-10's rollover sentence.
6. **Opus minor 3:** the M2 test asserts `cause == Stream` (or what HD-10's row says — make the two agree).
7. **Opus minor 5:** Test lines of SC-13a, SC-14 and TM-13f name the new acceptance tests.
8. **Neon minor 3 (adopted):** `Producer::consume` checks `host_bytes()` before `follow`, so a non-host first block registers no port clock.
Rows: re-anchor what moves; a row for item 2 (the contract path consuming the carry again) and for item 1's predicate if T24 no longer covers it. Same commands as round 1, plus `cargo test -p ezsdr-server --test protocol ea_06_schema_freeze` and `cargo test -p ezsdr-sink --test sink_vocabulary hd_14_schema_freeze`. Append "Fix round 2" to codefix-report.md, then stop.

---

## codefix3-brief

# Phase 10 D2 — code fix round 3 (2026-12-08; decided by the orchestrator)
Re-checks of round 2: Opus `codefix2-opus.md` PASS (3 text minors), Neon `codefix2-neon.md` FAIL (1 major, 2 minors). Full lists on round 2: 4753/4754 (G09 known). Same rules as codefix-brief.md (and the principle: a gap a drop may have touched is never `Omitted`).

1. **Neon M1 (adopted): the carry-keep predicate compares the rounded-up `at`.** `lower_tick` (crates/ezsdr-sink-capture/src/lib.rs:598-607) returns the first tick at or after `at` in the block's clock; when the conversion is `Inexact` and `at` lies before the block's first sample by less than one tick of that clock, `leading_gap_inside` is 0 and the carry is discarded, although the dropped block (possibly on another clock) lay at or after `at`. Rule: the carry of the block a capture starts in is kept when `at` itself is earlier than the block's first sample (compare the exact instant: `Exact(t) < first`, or `Inexact { floor, .. }` with `floor < first`), and discarded only when `at` is at or after the block's first sample, or the capture is untimed. Clipping (`clip_leading_gap`) and the start sample keep using the rounded-up tick. Failing test first: Neon's sequence (root R 10 MHz; X on R 1:1; Y on R 10:1, origin 100; capture(at = R@95, n = 20) on a capacity-1 DropOldest feed; X[95:100] evicted by flagless Y[0:10]; then Y[20:30] GAP_BEFORE|OMITTED lost = 10 → today one `Omitted` gap, `link_dropped` 0). A row that restores the rounded comparison, killed by it.
2. **Text minors (Opus 1–3, Neon minor 2):** HD-10's Changes row (design/10 near :196) drops round 1's "when the capture keeps a leading gap" and states the rule once; HD-10 :52 reads "a timed `at` earlier than the block's first sample" (the exact instant, per item 1) and "at the block's first sample or inside the block"; the code comment at lib.rs:275-276 and the test comment at tests/sink_capture.rs:914 describe the current rule; rename `leading_gap_is_kept` to what it now decides (e.g. `keeps_the_start_carry`), re-anchoring rows that name it.
3. Neon minor 1 (rejected, decided by the orchestrator): `blocks == 0` against `is_empty()` in the `Omitted` arm is unreachable through any `DataLink` (`DropCarry::absorb` sets `blocks = 1`); no change.
Same commands as round 2 (sink-capture tests, clippy on touched crates, `cargo fmt --all`, `rules.py --base 651f7dbf`). Append "Fix round 3" to codefix-report.md, then stop.
