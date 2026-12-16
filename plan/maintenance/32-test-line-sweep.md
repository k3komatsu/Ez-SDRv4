# 32 — Test-line sweep (2026-10-15/16)

| Field | Value |
|---|---|
| Status | Done for every accepted spec (01–11, 14, 16, 18) at base `0fa2001`; the fixes are one commit. A1's tests landed on 2026-10-16 (rows T01–T33); A2 and B go to Phase 8's plan (owner, 2026-10-16). A2 done on 2026-10-25 (rows T34–T45; [phase 8 reviews/a2-opus](../phase8/reviews/a2-opus.md)): five conditions were already tested, nine got tests. B waits for Phase 8 stage 4. A second sweep ran on 2026-10-25 (§ Second sweep): 263 checked findings applied to the Test lines, six spec/code disagreements left for the owner. A third ran on 2026-11-15 (§ Third sweep): 162 checked findings applied, Sol's review fixed, three spec/code disagreements amended to the code (owner). |
| Why | Every Sol review of DA-3 step 2 (specs 07, 09, 18) found Test lines or §6 rows that claimed more than their tests assert. No one had checked that across all specs. |
| Tool | [`tools/sweep/`](tools/sweep/sweep.py): `sweep.py` and its two briefs. Run it again before the freeze review ("全規則の確認", handoff §2). |

## Method

1. **Sweep.** DeepSeek V4.1 Flash, read-only, one fresh run per 15 rules (39 runs, 8 in parallel, on a detached worktree of `0fa2001`). Each run reads every rule's Test line and §6 row, opens each named test and its helpers, and returns JSON: `overclaim`, `silent_gap` (a condition no named test asserts and no `none named` lists), `stale_none_named`, `wrong_test`, each with path:line. `sweep.py check` confirms mechanically that every rule was answered, cited tests exist and evidence lines are in range. Result: 293 rules clean, 228 findings.
2. **Adversarial check.** A fresh DeepSeek run per chunk tried to refute each finding (an assertion in a helper, an unnamed test). 14 were refuted, 214 stood (167 confirmed, 43 partly right, 4 not checked).
3. **Spot check.** Haiku 5.5 checked 41 confirmed findings, up to 3 per spec: 37 were right. All 4 misses had the same shape: the condition was asserted by an existing test that the Test line did not name. So the fix brief makes "name the existing test" the first remedy, and "none named" the last.
4. **Fixes.** DeepSeek, one spec at a time, edited only Test lines, §6 rows and one Changes row per spec. Each finding was re-read against the tests first. Then `rules.py --base 0fa2001`.
5. **Review.** Sol 6.1 reviewed in four batches (01–04, 05–08, 09–16, 18): CHANGES_REQUIRED, 23 P1 in all. Most were older overclaims the sweep had missed; a few were new (a check name that no test asserts; a `none named` that a schema-freeze test pins). DeepSeek fixed them, plus sibling rows with the same defect. Sol re-checked all four batches: PASS.

Cost: about $3 of DeepSeek (paid `opencode-go`) and eight Sol runs.

Things learned:
- The free models (`opencode/deepseek-v4.1-flash-free`, `opencode-go/step-5-preview-free`) hit 429 within minutes under parallel load.
- Sol runs started at the same instant all hung at 0 bytes. Start each one only after the previous one is writing.
- A DeepSeek session can end with "Session interrupted: inactivity" and leave an old report's STATUS line behind. Check the log, not only the report.

## Open: conditions no test asserts

The commit adds 112 `none named` clauses to the specs' Test lines. Each one is a condition that no test asserts and that the audit and Sol found worth stating. Examples:

- KC-36's `Release` (no test exercises it).
- spec 14's "no descriptor for a component" refusal (unreachable from the tests).
- UR-12's refusal of a `source` that is not a node.
- RM-8's `Max`/`Range` applied values.
- RM-23's receive path delay.

Which ones get a test, and when, is the owner's decision, item by item. The candidates are the `none named` lines in `git show <this commit> -- design/`.

### Triage (2026-10-16)

DeepSeek read the code behind every `none named` condition the sweep added: 91 rules, 130 conditions. It sorted each into three classes. The full table, with each condition's reason, code location and test sketch, is [`32-triage.json`](32-triage.json).

- **A — needs a test (44).** A wrong implementation could break the condition without any other test noticing, and a small test without hardware can pin it.
  - **A1, Kernel, Sink, channel, Executor and Python (30):** TM-16c, TM-17a, TM-17b, SC-10, SC-20, SC-25, SC-31, SB-13, SB-30, SB-44, RS-24, RS-36, RS-39, KC-28, KC-30, KC-42, HD-8, HD-10, HD-16, CH-9, NX-3, EA-17. Done on 2026-10-16 (owner's decision): one test per condition, mutation rows T01–T33 (T31–T33 added after review), reviewed by Sol twice, and RS-36 now states that `abort` wins over `stop` (implemented and tested before, stated nowhere).
  - **A2, the radio Providers (14):** RM-11, RM-14, RM-18, MR-19, MR-25, MR-29, UR-13, UR-17, UR-18. Phase 8 (owner's decision). Most of them concern overflow and restart reporting, which audit D2 and #51 will change.
- **B — Phase 8, needs the device (4):**
  - SC-25: what the hardware radiated during a gap.
  - RM-23: the receive path delay.
  - UR-3: the per-handle last error.
  - UR-3: `sc16` on the wire.
- **C — stays `none named` (82).** Unreachable by design: a refusal the Kernel already prevents, such as spec 14's missing descriptor or UR-12's source that is not a node. Also forced by types, a process statement, or not worth the cost of a test, such as KC-36's `Release`, which nothing reads.


## Second sweep (2026-10-25)

Run at HEAD `2cf6431`, every accepted spec (01–11, 14, 16, 18; 40 chunks, 498 rules), with the same `tools/sweep/` (its extractor fixed in `57aa43d`: a run that reads its own brief leaves the brief's markers in the log).

1. **Sweep.** DeepSeek V4.1 Flash (`opencode-go`, `#max`), 8 in parallel: 281 rules clean, 273 findings (169 silent gaps, 94 overclaims, 6 wrong tests, 4 stale "none named").
2. **Adversarial check.** DeepSeek, 3 in parallel: 16 chunks on the free tier until its daily limit, 21 on `opencode-go`. 8 findings refuted.
3. **Sonnet check.** Claude Sonnet 5.5 subagents, one at a time, opened every test for all 265 remaining findings (7 batches of overclaims and wrong tests, 12 of gaps; about 0.7 M and 1.6 M tokens). Overclaims and wrong tests: 67 real, 28 partly, 1 not real. Gaps: 103 none named, 61 a test the line did not name already asserts it, 4 stale, 1 not real. The DeepSeek passes' typical miss was again an unnamed test or a helper that asserts the condition.
4. **Fixes.** One Sonnet subagent per spec, applying the checked wording to Test lines, tables, Checked-by sentences and one Changes row; `rules.py` after each.
5. **Review.** Sol 6.1 in four batches (01–04, 05–08, 09–16, 18): 3 FAIL, 1 PASS; 5 major (two "none named" a test does assert, three overclaims left) and 4 minor (a rationale inside a "none named" clause, wording). Fixed by Sonnet; Sol's re-review found two minor left (an overclaim's remainder, one more rationale), fixed by the orchestrator in Sol's wording.

The checked findings, each with its decision and applied wording, are [`32-sweep2.json`](32-sweep2.json).

Cost: about 6 % of the `opencode-go` month for the sweep and part of the check, part of the free tier's day, the Sonnet work above, and five Sol runs. A Gemini 4 Argon review in parallel with Sol was tried through `agy` and dropped: headless mode stops at the first tool without an allow rule, and the model used the usage limit fast.

Things learned:
- Sonnet checking every finding before the fix is worth its cost: 61 of 165 silent gaps had a test, which a "none named" would have hidden.
- Applying checked wording is light work (about 60–100 k tokens a spec); a Haiku run with "stop and report at the line-length limit or at a fix that asks for code" may do it.
- Tell the fixer that a "none named" clause states the condition only; spec 01 and 02 had rationale in parentheses before the brief said so.

Spec text that disagreed with the code; the owner decided each on 2026-10-25: the spec follows the code for MR-7, SE-6, KC-45, OV-21 and UR-34 (amended the same day), and the code follows the spec for SB-34 (a `needs` entry takes a free satisfying node before a bound shareable one, and one that finds every satisfying node bound by an exclusive binding is refused with `NodeAlreadyBound`, as a resource is; implemented the same day by a Sonnet subagent, rows T46–T48, Sol PASS after one fix round that added the free-first order Sol found missing):
- MR-7: the second `prepare`'s quoted reason ("one resource per MockRadio instance") is not the code's ("prepare was already called", `crates/ezsdr-mock-radio/src/lib.rs:2280`).
- SE-6: MockRadio's jitter stream `<device>/rx` no longer exists; the Mock builds only `<device>/rx/s<k>`.
- SB-34: a `needs` entry whose every matching node is bound is refused with `NoSingleInstance` (`crates/ezsdr-kernel/src/plan/validation.rs:104`), not `NodeAlreadyBound`.
- KC-45: `prepare.reports` is a map keyed by fragment, so the Manifest cannot hold "plan order".
- OV-21 lists four keys while the test Vocabulary declares seven.
- UR-34: `hw_b1_probe` does not fail on a non-OBX first board, B5 has no fake rehearsal, and B4 prints nothing.

## Third sweep (2026-11-15)

Run at `bc48078b` (after note 51, #67, #101, #77 and maintenance table 3), every accepted spec (40 chunks, 504 rules), on a detached worktree, with the paid `opencode-go` DeepSeek V4.1 Flash (`#max`) for every pass but the spot check (owner, 2026-11-15: the Go month had quota to spare; the Sonnet check of the second sweep moved to DeepSeek).

1. **Sweep.** 8 in parallel: 358 rules clean, 178 findings (112 silent gaps, 54 overclaims, 9 stale "none named", 3 wrong tests). Three chunks' JSON had a trailing comma or an invalid `\` escape; `sweep.py`'s extractor now retries a repaired copy. TM-1 got no answer.
2. **Adversarial check.** DeepSeek, 8 in parallel: 11 refuted, 125 confirmed, 42 partly.
3. **Check of every finding.** DeepSeek with the second sweep's Sonnet briefs (18 runs of about 10 findings, every test opened, "search for an unnamed test before none named" first): 57 none named, 49 a test the line did not name, 51 overclaims real or partly, 8 stale, 2 not real.
4. **Spot check.** Haiku 5.5 reopened 32 decisions (2–3 per spec): 30 right; the 2 misses (RS-23, MA-14a) were again an existing test the line did not name, and their corrected fixes were applied.
5. **Fixes.** DeepSeek, one spec at a time in the worktree, Test lines, tables and one Changes row per spec; `rules.py` after each. The orchestrator aligned three normative sentences the fixers reported (RS-27's Radio Model kinds, MA-20's `progressed` counting a pushed Action as NX-5 does, spec 18's citations of the withdrawn UR-24) and spec 10's `hd_14_schema_freeze` row, decided by the orchestrator, each with its Changes row.
6. **Review.** Sol 6.1 in four batches (01–04, 05–08, 09–16, 18): 4 FAIL, 2 major (KC-10's graph-link end that `v58_09_a_reactor_answers_a_ping_with_a_timed_pong` does pin; an overclaim left in `ur_30_the_plan_names_every_stream_at_the_stop`'s row) and 7 minor, fixed in Sol's wording by the orchestrator; an Opus re-check of the ten places: PASS.

The checked findings, each with its decision, fix, spot-check result and the four held for a decision on the rule text, are [`32-sweep3.json`](32-sweep3.json).

Spec text that disagreed with the code; the owner decided on 2026-11-15 ("推奨で") that the text follows the code, amended the same day with each rule's Test line: SB-46 (a `reject` coercion never reaches a PrepareReport; it is a violation), KC-30 (the reason carries the call after `<stage>`, and the run loop's Authority panic reads `authority panicked during next_wakeup`), KC-35 (a child Spec Run holds its parent's Lease, `kf_03_a_child_inherits_the_lease`).

Things learned:
- DeepSeek does the per-finding check with the Sonnet briefs at a fraction of the cost; its miss rate on the spot check (2 of 32) is of the same kind as before.
- Tell the fixers that a JSON answer must have no trailing comma and no backslash escapes but `\"` and `\\`.

## Kernel rule sweep (2026-11-15)

The first half of the freeze checklist's per-rule check (handoff §4, [28-forward-audit.md](28-forward-audit.md) "Before the freeze review"), run early at `83e3e6ba`: every rule of specs 01–06 and the OV and PO rules (355 rules, 27 chunks) against the code, Go DeepSeek V4.1 Flash (`#max`) for every pass. The Test-line question was the third sweep's above; this one asks whether the code does what each rule says and whether two rules contradict.

1. **Sweep.** 8 in parallel; two chunks lost to API timeouts were rerun. 54 findings (`differs`, `missing`, `stale_ref`, `contradiction`).
2. **Adversarial check.** 10 refuted, 44 stand.
3. **Check with a resolution.** DeepSeek reopened each and proposed one: 36 the rule follows the code, 2 the claim becomes a Forward obligation, 6 the code follows the rule. The orchestrator read the code of the code-side ones and filed them: #102 (a continuity hole, SC-31c), #103 (the device-paced start batch admitted outside the admission lock, KC-24a), #104 (a Provider's report not checked for non-ASCII keys, SB-9a), #105 (`EventSource`'s unit variants, the withdrawn-rule list, doc comments).
4. **Rule text.** DeepSeek, one file at a time; the orchestrator rewrote SB-26 (four names reserved, three read) and aligned two explanatory sentences of the Phase 2 record with PO-8. Decided by the orchestrator, after the owner's "推奨で" for the same kind of change: the text follows the code with no change of behaviour, the four user-visible ones (RS-5, RS-11a, RS-35, RS-41: what the Manifest records) included.
5. **Review.** Sol 6.1 in two batches: 2 FAIL, 4 major (TM-16c's `wait_until`, SC-25's ending `Stop`, KC-12a's step number, RS-41 against MA-42) and 5 minor, fixed by the orchestrator; an Opus re-check: PASS, and its two notes applied (KC-44 names the `instance()` panic, RS-41 any held slot).

The findings with their resolutions are [`32-kernel-rules.json`](32-kernel-rules.json). Left: the Vision's §14 fidelity sentence still says every bound Provider (MA-42 and RS-41 are normative); SB-26's "a Kernel read of a Vocabulary's section is not expressible (OV-21)" overstates (RS-25a compares such a section unread), noted by the re-check outside the diff. The second half of the freeze check (the rules of specs 07–18) waits until Phase 10, when those specs stop moving.

## Rule sweep, second half (2026-12-16)

The second half of the freeze checklist's per-rule check: every rule of specs 07–18 (264 rules, 19 chunks) against the code, at `4c9a2f46`, Go DeepSeek V4.1 Flash (`#max`) for the sweep, adversarial check and resolution passes (the Kernel sweep's briefs, widened to the Vocabulary and Module crates and to contradictions across specs 01–18).

1. **Sweep.** 8 in parallel: 213 rules clean, 63 findings (40 `differs`, 21 `contradiction`, 2 `stale_ref`).
2. **Adversarial check.** 4 refuted, 59 stand (4 partly).
3. **Resolution.** DeepSeek reopened each: 46 the rule follows the code, 13 the code follows the rule. A Haiku spot check of 12 rule-side decisions (first and last per spec): 12 right.
4. **Code-side check.** Opus read the code of the 13: 1 not real; 3 the rule should follow the code instead (MR-7's lookup-failure kind, UR-19's alignment event, UR-34's layout); 9 real, filed as #156 (UHD transmit event times in the transmit SampleClock, RM-11), #157 (a loss while opening a multi-device binding frees the devices already opened, UR-5h), #158 (a cancelled Replay upload hands the link over before the hold ends, UR-28b), #159 (MR-31's message names the wrong maximum), #160 (three literal mismatches no experimenter reaches; and (d), EA-17b's `numpy.timedelta64` escaping as `OverflowError`), #161 (`Rx.pieces`, EA-17g).
5. **Owner decisions (2026-12-16).** #156: the UHD Module follows RM-11 and MockRadio, RM-11 is not relaxed. #161: add `Rx.pieces` delegating to `Output.pieces`, EA-17g/EA-16 are not narrowed. UR-19: the rule follows the code, which keeps the alignment event (`ALIGNMENT_ERROR` with the read's device loss, possibly zero) for a report consumed without a jump.
6. **Rule text.** DeepSeek, one spec at a time in a worktree, the 49 rule-side wordings, plus three cross-file alignments (spec 04's Not-in-scope row, TM-15, a MockRadio doc comment). Decided by the orchestrator, as for the Kernel half: the text follows the code with no change of behaviour, the user-visible ones included (about 30, listed in the reviews: e.g. `ServerError.reply`, streams given as a tuple or range, SigMF file names, MockRadio's nine sections, MR-7's `Rejected`).
7. **Review.** Astra (high) FAIL, 6 major (EA-17b, RM-18/SC-18 flags, UR-19's accumulation, UR-26's rounding, UR-2's `reached: false`, EA-17's seam) plus Test-line and inherited DA-1 items; Neon FAIL, 2 major (EA-17b, UR-5h against UR-5) and 1 minor. DeepSeek applied them, each confirmed against the code; Neon's re-check: PASS, its one minor (only a positive `timedelta64` escapes) fixed by the orchestrator.

The findings with their decisions are [`32-rules-07-18.json`](32-rules-07-18.json). With the Kernel half above, every accepted rule has now been checked against the code once before the freeze.
