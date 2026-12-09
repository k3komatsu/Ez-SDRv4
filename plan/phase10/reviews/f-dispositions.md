# Phase 10 stage F: reviews and dispositions (orchestrator, 2026-12-08 to 12-09)

The stage: a Session's graph on the server and in Python (`connect(session_spec=, inputs=)`, a Spec's document shape as `run` takes it), the capture Sink's cancel and the seam between queued captures (S1), timed-out requests that are cancelled (`CaptureTimeout(artifact=)`), `Output` / `sdr.output(name)` and `pieces`, the example embedding server with its squelch, `run_process` moved into the library, and the rewrites of KL-21, KL-22, KL-24, KL-48, KL-53. Design: [../01-design.md](../01-design.md); the design briefs and the test-plan brief [f-brief.md](f-brief.md); Fable's comparison of the two drafts [f-fable-design.md](f-fable-design.md); the final test plan [f-test-plan.md](f-test-plan.md); Sol's reviews [f-sol-plan-review.md](f-sol-plan-review.md) and [f-sol-code-review.md](f-sol-code-review.md). The sub-step reviews by Opus and Gemini 4 Neon, the fix reports and the mutation logs stay outside the repository (raw logs and agent transcripts, AGENTS §9); their dispositions are below.

Sub-steps F1 to F5 were implemented on branch `work/p10`, one local commit each, and land as one squashed commit at the gate. Full mutation lists before Sol's code review: 4928 of 4929 rows (G09 is a known survivor); after the fix round the impact rows were 3338 of 3340, and the two ERROR rows (F15, P10F4-25) were mutants that did not compile; their rows were corrected (see "Fix-round follow-ups").

Gate (2026-12-09, base `ad4dc1b6` after the rebase onto 8c-1): PASS — fmt, 4 740 tests, clippy, rules, the UHD build and 1 101 tests, Python 3.14 and 3.9 (270 each), the end-to-end cases, and 5 045 of 5 046 mutation rows (the one left is the known survivor `phase7/G09`); [f-gate.json](f-gate.json). Neon's re-check of the fix round came after the gate; its spec-text fixes (below) changed no code or test.

## Counts

| Round | Reviewer | Verdict | Major | Minor |
|---|---|---|---|---|
| design | Fable 5.2 | compares Opus's and Carbon's drafts; adopts Opus's S1 and 13 orchestrator points; finds Carbon's carry premise wrong | not counted | not counted |
| test plan rev 1 | Sol 6.2 | FAIL | 7 | 3 (grouped bullets) |
| test plan rev 1 | Gemini 4 Neon | FAIL | 7 | 7 |
| test plan rev 2 re-check | Opus | NOT READY | 3 | 12 |
| F1 | Opus | FAIL | 2 | 9 |
| F1 | Gemini 4 Neon | FAIL | 4 | 4 |
| F1 fix | Opus | FAIL | 2 | 6 |
| F1 fix | Gemini 4 Neon | FAIL | 2 | 3 |
| F2 | Opus | PASS | 0 | 6 |
| F2 | Gemini 4 Neon | PASS | 0 | 5 |
| F3 | Gemini 4 Neon | FAIL | 2 | 4 |
| F3 fix | Gemini 4 Neon | FAIL | 1 | 2 |
| F4 | Opus | PASS | 0 | 14 |
| F4 | Gemini 4 Neon | FAIL | 3 | 4 (grouped bullets) |
| F4 fix | Opus | PASS | 0 | 3 |
| F4 fix | Gemini 4 Neon | PASS | 0 | 0 (3 notes) |
| F5 | Gemini 4 Neon | FAIL | 3 | 6 |
| F5 fix | Gemini 4 Neon | FAIL | 3 | 1 |
| stage code review | Sol 6.2 | FAIL | 3 | 4 (grouped bullets) |
| code fix re-check | Opus | PASS | 0 | 4 (4 notes) |

The F1 fix reviews failed on the same two mechanical mutation rows (a mutant that did not compile and a filter naming a renamed test); the code fixes were right. The F5 fix review's three majors were one cause (the KL entries restated the Sink's seam rules and got a case wrong each round); the answer was to say less and cite the rule. Sol's code-review majors were three: `Output.pieces` inside `aligned`, Spec Run readers deriving a width from a port name, and `connect` copying `session_spec` after the reply.

## Mechanisms

Matched against [../../maintenance/failure-mechanisms.md](../../maintenance/failure-mechanisms.md) (decided by the orchestrator); a finding without a fitting definition is "none".

| Finding | Source | Mechanism |
|---|---|---|
| a first block's `DropCarry` misplaced when the known start equals the first sample (SC-30b); the carry decided by `known start < first` | Neon F1 M1, Opus F1 minor 1 | `pending-provenance-collapsed` |
| clipping the first header cannot record the full seam interval when the link dropped a block | Sol plan M2 | `pending-provenance-collapsed` |
| the example's Squelch turned a delivered `DropCarry` into `Omitted` (loss must win) | Neon F3 M2, then F3 fix M2a | `pending-provenance-collapsed` |
| `_cancel` matched the answer by the request's id and ignored the cancel's own id | Neon F4 M2, Opus F4 minor 9 | `correlation-by-partial-key` |
| a stale seam after a skipped timed front fabricates a `LinkDrop` gap | Opus F1 M1, Neon F1 M2 | none (a rule of the new seam, found by the first review and pinned by `f1_22`) |
| `Output.pieces` inside `aligned`; Spec Run readers' width from a port name; `connect`'s late copy of `session_spec` | Sol code review M1 to M3 (Neon F4 M3 for the copy) | none |
| the KL restatements of the seam rules | Neon F5 and F5 fix | none (text duplicated a rule: AGENTS §2 "a topic is written once") |
| the rest (rows that do not compile, stale filters, missing tests, spec text) | all rounds | none |

Three sightings of `pending-provenance-collapsed` came from a design the stage introduced (the seam); each was fixed locally, with a test and a row, where the carry belongs to the capture it describes. No count changes: review findings are not issues.

## Owner decisions

- 2026-12-08, Q1 to Q9, and 2026-12-09 (the KL rewrites; the `aligned` refusal; the KL-22 and KL-24 sentences), as recorded:
  - 2026-12-08 owner Q1: yes — a timed-out capture request is cancelled (radio captures too); not started -> CaptureTimeout(artifact=None), started -> partial in e.artifact; the handle is dead after a timeout (wait_for to wait); default timeout unchanged (n/rate+1).
  - 2026-12-08 owner Q2: yes — S1: a later capture inherits the earlier capture's end; a gap between them is recorded at the later capture's head with its cause (CaptureGap, Omitted) ; single capture() calls unchanged.
  - 2026-12-08 owner Q3: yes — add a call that waits like result (timeout and cancel) and returns the Piece list with times (provisional out.pieces(handle, timeout)); one piece when whole, split at gaps, empty when nothing.
  - 2026-12-08 owner Q4: yes — sdr.output("<recorder>") request/result/capture; timeout required for an output that is not a radio receive stream (Error before sending).
  - 2026-12-08 owner Q5: yes — an example embedding server (squelch) in the tree, new examples use it; README's 'every example runs on the default Mock' gains this one exception; Python adds guidance to RunEnded (NX-3) when the shipped server is given a component.
  - 2026-12-08 owner Q6: as is — a cancel entry in the action log and sink.REQUEST_REJECTED (Warning) for a request not yet started; same as a request a Stop discarded; no new schema.
  - 2026-12-08 owner Q7: no public cancel(handle); leftover requests are discarded with sdr.stop(Target.output(name)); can be added later.
  - 2026-12-08 owner Q8: yes — KL-24, KL-53, KL-48, KL-21/22 rewritten in stage F's commit; the owner sees the text after implementation.
  - 2026-12-08 owner Q9: yes — connect(…, session_spec={version required, …}, inputs=[(ref, bytes)]) same shape as run; Python does not inject version.
  - Owner (2026-12-09): the five KL rewrites (KL-21, KL-22, KL-24, KL-48, KL-53) as in F5-kl.md after the re-check round — approved.
  - 2026-12-09 (owner): inside `aligned()` every waiting call (`result`, `capture`, `pieces` on `Rx` and `Output`) is refused before anything is sent; the booking calls (`repeat`, `switch`, `start`, `request`) keep the block's instant as before (EA-16; re-check m2).
  - 2026-12-09 (owner): the KL-22 and KL-24 sentences of sol-fix-kl.md (KL-22's second edit with its Evidence; KL-24 with the shipped-server test) approved.

## Decisions by the orchestrator (one line each; the owner may reverse any)

- A timed-out request is cancelled once and not waited for again; the Python client tells a cancel's own `REQUEST_REJECTED` from an HD-14 refusal by the cancel's id (plan-open 1, F4 M2).
- S1's seam applies to queued requests of a Spec Run too; an untimed request takes the seam as its only bound, a timed one `max(at, seam)`; the seam does not cross a SampleClock change (D-A, D-B, re-check M1 to M3).
- An untimed `cancel` from any origin is taken, one with an `at` is refused (F1 Neon M3).
- `pieces` after an unstarted timeout returns `[]` and kills the handle; a dead handle raises plain `Error` (D-C, D-D, Sol plan M5).
- `for_child_run` only for `run_child`; top-level `run()` keeps graph placements; orphan input bytes are dropped as `run` does (Sol plan M6, F2).
- The example binary fail-stops with `_exit(3)` as the shipped one does; the Squelch refuses a non-cf32 input at `prepare` (F3).
- The memory check stays radio-only on the client; a component output's bound is the server's `capture_memory` (F4 m6).
- KL-21 and KL-22 say less and cite the rule (F5 fix).
- Every waiting call refuses inside `aligned` before any frame (Sol S1; owner approved 2026-12-09).
- One contract lookup for the Session's and a Spec Run's readers; one deep copy of `session_spec`, taken in `connect` before encoding (Sol S2, S3).
- Fix-round rows P10F4-25 to P10F4-29 added; F15 and P10F4-25 re-anchored; P10F4-22 removed as covered by P10F4-29.
- F3 reviewed by Neon alone (not risky); F1-19 moved to F4.

## Dispositions, in order

Merged from the per-round files (the orchestrator's text as written; the review files they name stay outside the repository).

## Test plan: open points, rev 1 and rev 2 reviews

### 段 F 試験計画 rev 1 の §8 の開いた点 — decided by the orchestrator (2026-12-08)
1. 取り消しの答えが遅れたとき：Python は取り消しの submit の返事までの event を読み，その要求が満ちた（capture が書かれた）印があれば，時間切れでなくその capture を返す．待ち足しはしない．`wait_finished_for` が submit の返事の前に答えを出すかを Sol に確かめさせる（[I] のまま計画に残す）．
2. S1 が HD-10 の「untimed の capture は carry を捨てる」を改める：HD-10 を書き直す（F1 の design/ の文に入れる）．実機では後ろの要求が届いていたかで継ぎ目の記録が変わりうる：KL-21・22 の書き直し（owner Q8）に一行足す．Simulation は決定的．
3. `pieces(handle, timeout)` の空：owner の Q3 のとおり，時間切れで何も取れていなければ空の列を返す（例外にしない）．`result` は今のとおり `CaptureTimeout` を投げる．計画の提案（空でなく例外）は採らない．
4. 満ちた後に届いた取り消しの Warning `REQUEST_REJECTED`：例と gate が Warning を失敗にしないことを F4/F5 で確かめる（試験を一つ）．
5. 計画の F1-15 のとおり．

## Plan rev 1 reviews (Sol `sol-plan-review.md` FAIL, 7 majors; Neon `neon-plan-review.md`) — decided by the orchestrator
Adopt every Sol major and minor as stated, and every Neon finding that does not contradict owner-decisions.md (Neon's file not yet adjudicated in detail; read it and adopt what is sound, listing any you reject with the reason). Sol M2: Q2 means the full interval — the later capture's head records the gap from the earlier capture's end to its first sample ([10, 30) in Sol's sequence), with `lost`, `link_dropped` and cause; plan the continuity-builder rule for a known start. Sol M5: `pieces` after an unstarted timeout submits one cancel, returns [] and kills the handle for both `pieces` and `result`; handles carry Session identity. Sol M6: `for_child_run` only for `run_child`; top-level `run()` keeps graph placements.

## Plan rev 2's D-A..D-D — decided by the orchestrator (2026-12-09)
- D-A: the Sink keeps `at = now` for an untimed capture and applies `max(at, seam)`; a seam exists only when a request closed with a successor already queued, so a single `capture()` after an empty queue is unchanged (owner Q2). F1-0 characterizes today's single `capture()` first.
- D-B: the seam applies only on the same clock id; on any clock change it is dropped (Fable §3-8: no conversion, no seam); the clock change's own records stand; `hd_10_contract_changes_keep_drop_carry_on_the_outgoing_capture` unchanged.
- D-C: `out.pieces` returns the partial's pieces with no exception when a started request times out (follows owner Q3: no exceptions in the example flow).
- D-D: a dead handle raises plain `Error` naming the earlier timeout (follows owner Q1).

## Re-check of rev 2 (Opus `opus-plan-recheck.md` NOT READY, 3 majors, 12 minors) — decided by the orchestrator; no further plan re-check (AGENTS §9 step 3), what remains goes to failing-first tests and F1's review
- M1: D-A re-decided — an untimed request takes the seam as its only lower bound when a seam exists (else `at = now` as today); a timed request takes `max(at, seam)`; a single `capture()` on an empty queue is unchanged.
- M2: the gap's known start is the request's own start bound (`max(at, seam)` for a timed request, the seam for an untimed one); F1-12 asserts the gap's `start`, `len`, `lost`.
- M3: S1 applies to queued requests of a Spec Run too (the Sink cannot tell them apart; owner Q2's intent is that the gap is recorded); F1-10b becomes that positive test; the §C audit adds the Spec Run tests that queue requests and the `#[ignore]` hardware tests whose expectations come from the gap map (`sc16.rs`, `uhd_d2.rs`, `common/mod.rs`, …) with their FakeDevice rehearsals (AGENTS §9 hardware tests: an audit table in the F1 report).
- Minors: all adopted as stated (F1-12b oracle, F1-10 causes `Omitted`/`LinkDrop`/`Stream`/`OverflowRestart`, SC-30/30b text and `kernel_surface`, Python tells a cancel's `REQUEST_REJECTED(R)` from an HD-14 refusal by the cancel's own id, P-4 keeps completed handles readable with `keep=True`, P-2's oracle, F1-17b's comparison method, F1-21 is the ThreadedProvider, row ⑮ per D-B, the Stop rule for F1-8c written).
- F1-19 moves to F4 (the Python cancel while the data thread is blocked, on the FakeDevice with a session_spec), decided by the orchestrator.
- F2: orphan input bytes not declared by a session_spec are dropped as run does (KC-9; owner Q9 'same shape as run'); F2-8's open count not asserted on the Mock; F2-1's samples-reach-the-Sink test comes with F3's example server (F3-3) — decided by the orchestrator.
- F3 is reviewed by Neon alone (not risky: a move with its tests unchanged, plus an example binary), decided by the orchestrator.

## F1

_F1 sub-step review dispositions (Opus `opus-F1-review.md` FAIL 2 majors 9 minors; Neon `neon-F1-review.md` FAIL 4 majors 4 minors) — decided by the orchestrator_

Majors, each failing-first (the test fails on the current code, recorded) with a row:
- Opus M1 = Neon M2: a stale seam after a timed front skipped delivered blocks and was cancelled fabricates a `LinkDrop` gap. While the front has not started, a same-clock seam moves forward over the samples the Sink skips; HD-10 says so; `max(at, seam)` for the waiting request unchanged. Opus's sequence as the test.
- Neon M1: `ContinuityBuilder::starting_at` misplaces a first-block `DropCarry` when `t == start` (SC-30b); with Opus minor 1 (decide the carry by `known start < first`, one rule for the carry check and the map's known start).
- Neon M3: a Module's / Reactor's untimed `Command { at: None }` cancel is refused; accept it (an untimed cancel from any origin), fix `f1_6`'s input; Opus minor 5 follows.
- Opus M2 = Neon M4: `f1_11` / `f1_13` must reach a seam before cancel and Stop (plan F1-11b ①②, F1-11c); `f1_8c` asserts the gap map; P10F1-09 killed; a row for the seam clear in `cancel`.
Minors: all of Opus's (HD-16 lists a cancel-closed partial; SC-30 first-block rule's known-start exception and SC-30b's Test line; HD-10's old `max(at, end)` sentence vs D-A; HD-11's test list; a row for the always-draining Stop; `f1_21` (b) checks the answer's id; F1-8 ③, m12, F1-10 ③ with `OMITTED`; the audit table lists `n47s5.rs`, `c7.rs`, `n74smoke.rs`, `two.rs`, `fake.rs`) and Neon's m1–m4 (including `cleanup()` clears the seam), unless one contradicts the above — list any rejected with its reason.

## Fix re-checks (Opus `opus-F1-fix-review.md`, Neon `neon-F1-fix-review.md`: both FAIL on the same two broken rows; the code fixes are correct) — decided by the orchestrator
Adopt: P10F1-14 → a compiling mutant (`"self.seam = Some(end);"` → `"let _ = end;"`, killed by `f1_22`); P10F1-06's filter → the renamed test; a row for the Kernel `first_block` vs `first` fix; spec 02 §6, SC-30/30b and the `starting_at` rustdoc say what the code does for a first block exactly at the known start with `GAP_BEFORE` (refused `GapFlagWithoutJump`; the Sink cannot reach it); HD-10 wording (the seam moves over the rest of a block too; the leading-gap sentence with a seam), HD-10/HD-11 Test lists, SC-30's Test line, the Changes row link; drop `f1_13`'s case that repeats `f1_11c`. Note: with a fractional `at` and `ceil(at) == first`, no seam → gap, seam → no gap; HD-10 states both (accepted).

## F2

_F2 sub-step review dispositions (Opus `opus-F2-review.md` PASS 0 major 6 minor 4 notes; Neon `neon-F2-review.md` PASS 0 major 5 minor 3 notes) — decided by the orchestrator_

Adopt every minor of both: EA-10 names `connect_session_spec`, its validator list says which refusals come at validate and which at plan, its Test line in DA-1 form names the Lease-order, response-shape and body-without-inputs tests, and EA-10 or EA-4 says body bytes no `session_spec` declares are dropped (KC-9); EA-10c lists the `session_spec` parse and the `inputs` size checks; EA-14 cites RS-25a / `for_child_run` instead of restating its list (no "stage F2" in rule text; the `lib.rs` comment likewise); EA-14a's inline "Checked by" folds into its Test line; spec 04's RS-25a change gets its own 2026-12-09 Changes row; a row for the Lease-before-`session_spec` order; `without_feeds`'s doc comment says it is the top-level `run` default (EA-14a); F2-12's test exercises a `feed` that names a missing component (SB-17 at validate) or is renamed to what it tests.
Notes adopted: the top-level `run` case's default profile carries a `feed` on `rec` so the one test proves both halves; the wrong-payload branch asserts `KC-9` in the termination; P10F2-2 mutates the order itself (split after `session_dir()`), P10F2-9 anchors on `SessionSpec::from_json` without crossing into `split_inputs`; drop the three leftover setup lines. The `mod f2` helpers' third copy moves to F3's example server (F3 brief).

## F3

_F3 sub-step review dispositions (Neon `neon-F3-review.md` FAIL 2 major 4 minor 2 notes; impact rows 611/611) — decided by the orchestrator_

- M1 adopted: the example binary's fail-stop uses `_exit(3)` as the shipped binary does (ezsdr-acceptance links libuhd under `uhd`); its comment's premise removed; a test or row that tells `_exit` from `exit` where practical, else EA-7/EA-15 say both binaries use `_exit` and the shared check names both.
- M2 adopted, failing-first where the code can be broken by hand first: Squelch unit tests (a) loss over `Omitted` — an input carry with a dropped block and a carried `RESTARTED` reach the output as loss, never `OMITTED`; (b) a mid-block `SetParameter` takes effect at the next block boundary (the threshold is read at the block's first sample); plus interior `Omitted` (open → quiet → open), a burst crossing a block boundary, a fractional threshold and a burst with non-zero `im`. A row breaks each of (a) and (b).
- Minors adopted: EA-9 / EA-15 / EA-7 texts (the library's `run_process` reads the environment and starts the timer for any binary built on it; EA-7's first paragraph and DA-1 Test line); Squelch refuses a non-`cf32` input at `prepare` with a test; `f3_6` keeps `protocol.rs`'s `alive_until`, `EZSDR-INFRA:` marker and `child.wait()`, and a binary-level check that the example server carries its implementations (a `session_spec` naming the squelch connects through the binary); KL-43's evidence path to `process.rs`.
- Notes adopted: scope the `po_11` exemption of `process.rs` to `thread::Builder`; P10F3-6's name; the leftover `Config { implementations: vec![responder::implementation()], … }` in `component_actions.rs` uses the shared helper if it is the same.

## Re-check (Neon `neon-F3-fix-review.md` FAIL 1 major 2 minor 2 notes; rows 9/10, P10F3-8 SURVIVED) — decided by the orchestrator
- M (M2a open) adopted: a test that delivers a non-empty `DropCarry` to the Squelch — Neon's recommended option 1 (drive `squelch::implementation()` from `stream_clock::source()` over a `("drop_oldest", 1)` link with one script step publishing ≥ 2 blocks, as `tests/stream_clock.rs` does), both cases (carried `RESTARTED` → `OverflowRestart`; a dropped plain block before a loud one → loss, never `OMITTED`); failing-first by breaking line 92 by hand; P10F3-8 points at it. Keep the Session `rx_overflow` test.
- Minors and notes adopted: EA-7 line 46 and its DA-1 Test line, EA-9's Checked-by clause, the Changes row lists EA-7/EA-9/EA-15; P10F3-6's name; drop `Setup::capacity` if unused and the redundant contract line; the second burst in `[6000, 8000)`.
- F3 re-check: the second burst in [6000, 8000) rejected by the implementer (the 1 500-sample capture ends inside the first open block; the closing side is held by f3_2_a_threshold_…); accepted by the orchestrator.

## F4

_F4 sub-step review dispositions (Opus `opus-F4-review.md` PASS 0 major 14 minor 5 notes; Neon `neon-F4-review.md` FAIL 3 major) — decided by the orchestrator_

Majors, failing-first where a test can show them:
- Neon M1: gate.py's `EXAMPLE_BUILD` builds only the example binary (`--bin` selects across packages); build both binaries (`--bins` or two `--bin`), the same in `test_example_server.py`, and gate.py's self-test asserts both are built.
- Neon M2 = Opus m9: `_cancel` decides by the cancel's own dispatched id (R3 m4, plan-open-dispositions): a `REQUEST_REJECTED` on our cancel's id means the request had already left the queue — return its own outcome (`CAPTURE_WRITTEN` whole or partial, or raise `Rejected` for its rejection); write P-3d and Neon's two counterexamples (a Stop closing the request partial before our cancel; another actor's cancel) as scripted tests.
- Neon M3 = Opus m8: `session_spec` deep-copied at `connect`, with a scripted test mutating it afterwards.
Minors, all of Opus's (m1–m14) and Neon's (1–4) unless one contradicts the above — EA-16 exports (`Output`, `Session.output`, `aligned`, Seconds), EA-17 / EA-17a / EA-17c / `session.py:223` texts, EA-17f one topic per rule, `Output.capture` checks memory before any frame, handle ownership checks the recorder (a component output's handle never gets a radio's default timeout), one capture path for `Rx` and `Output` (Opus m5) and `Session._feeds` removed, P-8e `not_held` and the `at` assertion, P-2 exact, P-3 sample bytes, the cancel-refused branch with a test and a row, a row for P-5's default timeout, P10F4-2/-3 made to fail on their test's assertion, F1-17b's host pause and foreign answer, `test_ea_16_rx_stop_then_start` checks values, the stale message, test leftovers, `aligned` symmetry; F4-renames.txt present and passed to rules.py. The F1-19 Rust test (threads, a real 5 s bound) repeated 20 times through rdev.
- F4 fix: Opus m6 left (the client does not know a component port's channel count; the memory check stays radio-only, the server's capture_memory bounds the rest) and N3 left to F5's text pass; P10F4-13 dropped (Output.pieces no longer refuses inside aligned) — accepted by the orchestrator.

## Re-checks (Opus `opus-F4-fix-review.md` PASS 3 minor 2 notes; Neon `neon-F4-fix-review.md` PASS 0 minor 3 notes); first impact run 3330/3331 — decided by the orchestrator
- Row N74S4-SNAPSHOT-FEEDS SURVIVED on the F4 tree (before the fix round): the width now comes through `_feed_bps`; check on the fixed tree whether its anchor still names the path the width takes, and retarget it to the line that reads the connected bindings (killed by `test_ea_17_the_recorder_and_its_width_are_those_the_session_connected_with`), or retire it with the reason if another row holds that behaviour.
- Opus m-A (`test_ea_16_rx_stop_then_start`: assert each capture's continuity starts at the new SampleClock's origin; fix the helper's docstring), m-B (EA-17g says a component output skips EA-17b's client-side check), m-C (the `aligned` row says `Output.request` takes the block's instant); notes N1 (one test with the cancel's rejection before the request's answer) and N2 (the scripted HD-14 text matches the Sink's).

## F5

_F5 sub-step review dispositions (Neon `neon-F5-review.md` FAIL 3 major 6 minor) — decided by the orchestrator_

- M1: the examples break `v58_10_experiments_name_no_mock_type` (EA-18): move the squelch's binding / spec / threshold into `python/examples/env/squelch.json` (the `_common.py` convention), no "Mock" or "ezsdr.exec" in an example's text; run that test (and the whole ezsdr-acceptance suite) through rdev.
- M2: KL-21's hardware sentence corrected to what the Sink does: the gap is recorded at the later capture's head when the later request was already queued when the earlier capture finished; otherwise the later capture starts without a seam (its gap clipped to its own `at`, or none); which happens on a USRP depends on host time (INFERRED). Never "inside the earlier one".
- M3: KL-22's workaround: `ContinuityMap.first` is the first sample's TimePoint only when the capture has no leading gap; with a seam gap it is the gap's start, and `pieces` gives the first sample; the new USRP sentence marked INFERRED with M2's condition.
- Minors m1–m6 adopted as Neon states them (the example does not start a server it does not need and refuses a hardware profile if it transmits on the simulation only, the short-samples guard in `frames_in`, the drain keeps the last queued captures, tighter assertions in `test_examples.py` and its docstring, the maintainability nits, the KL / HD-16 / README editorial points). `F5-kl.md` updated to the new texts (the owner reads it).

## Re-check (Neon `neon-F5-fix-review.md` FAIL 3 major 1 minor) — decided by the orchestrator
The three majors are the same cause: KL-21/22 restate the Sink's seam and clipping rules in their own words and get a case wrong each round. Fix by saying less, not more: a KL entry states what a user sees and cites the rule (HD-10, HD-11, EA-17f) for the mechanism (AGENTS §2: a topic is written once).
- KL-21 When: a queued capture may start with a gap of cause `Omitted` at its head for the samples a component left out before it (HD-10); whether it does depends on the queue at the moment the earlier capture finished, so in Simulation the same script gives the same captures and on a USRP it can differ with host time (INFERRED). No restatement of clipping or admission instants.
- KL-22 When: drop the parenthetical's case list; say a timed-out request is cancelled and no longer holds the queue, and where the next request starts follows HD-10 / EA-17f. Workaround: `ContinuityMap.first` is the start of the capture's known interval, which is before the first sample whenever the capture has a leading gap; `pieces` gives each piece's first sample.
- m7: the docstring and README name only what the example needs.
Every KL sentence that remains is checked against the code and the cited rule, with the code point in the report.

## Stage code review (Sol) and its re-check

_Stage F code review dispositions (Sol `sol-code-review.md` FAIL 3 major 4 minor; full lists before it 4928/4929, G09 known) — decided by the orchestrator_

Majors, each failing-first from Sol's sequence, with a row:
- S1: `Output.pieces()` inside `aligned()` sends `wait_for` and can advance past `t`. This reverses the F4 re-check's "symmetry" change (P10F4-13 dropped on Neon's minor): every call that would wait (`pieces`, `result`, `capture`, on `Rx` and `Output`) refuses inside `aligned()` before any frame, leaving the handle usable; rev 3 P-8e's test asserts no frame is sent. Restore a row for it.
- S2: Spec Run readers (`RunResult.capture`, `RunResult.pieces`, `Session.pieces` on a child Run's artifact) derive a component port's width from its name. One contract lookup shared by Session and Spec Run readers (Fable disposition 9), reading the graph from the Run's Manifest for a Spec Run; both readers tested with the same sc16 fixture.
- S3: `connect()` copies the caller's `session_spec` after the reply; snapshot once before encoding and use that one value for the request and the Session; the test changes the dict while `connect` waits (scripted connection).
Minors adopted:
- HD-10 states the contract-change rule as the Sink does it (a same-clock contract change at an exact fill keeps the seam; only a block of the new contract closing the front clears it), with a test pinning the exact-fill boundary; HD-10's separate "Seam checked by" paragraph becomes DA-1's Test line, HD-11's history moves to Changes, and the seven trailing-whitespace lines go.
- The Python determinism test pauses longer than the timeout inside one script (rev 3 F1-17b); the example's Warning assertion includes the cancel's own Warning after a capture has filled (F5-5).
- KL-22: Simulation meets `at` only where the samples exist (a component may omit them); KL-24: top-level `ezsdr.run()` returns a failed Manifest when NX-3 fails at prepare. These two KL edits go to the owner before the gate.
- The shorter anchors for F1-20, F1-21, F2-6, F3-4, F4-6 (each anchoring once, the same program).

## Re-check (Opus `opus-sol-fix-review.md` PASS 4 minor 4 notes) — decided by the orchestrator unless marked owner
- m1: delete the duplicated `Rx` guards and the false comment (the recorder lookup sends no `status`); point P10F4-27 at `Output.capture`'s guard, killed through the frame count.
- m2 (owner): EA-16's `aligned` row, its Tests row and the docstring say every waiting call (`result`, `capture`, `pieces`) is refused inside `aligned()`; on main `rx.result` inside `aligned` was allowed — a new user-visible refusal, brought to the owner 2026-12-09 with the recommendation to keep it.
- m3: the refusal for a Spec Run output of unknown contract gets a test (or is shown unreachable and removed), and `Session.pieces`'s message for that artifact says what is true.
- m4 (owner, with the KL text): KL-22's parenthetical says a component's omitted leading stretch is recorded as a gap (`capture()` raises `CaptureGap`; `pieces` gives the samples after it), checked against HD-10 and a test.
- Notes: two different pauses in the determinism test (F1-17b); `_port_contract` reuses `_port_width`'s lookup; one deep copy; the HD-11 Changes row's date.

## Fix-round follow-ups (orchestrator requests, 2026-12-09)

- KL-24's new clause was unverified: a test on the shipped server (`test_a_top_level_run_of_a_component_spec_on_the_shipped_server_returns_a_failed_manifest`) shows `ezsdr.run` raises nothing and returns a `RunResult` whose termination is `failed` at stage `prepare` with NX-3; KL-24 says exactly that and names the test.
- KL-22's sentence on a timed `at` inside an omitted stretch got its own test (`test_ea_17_a_timed_capture_whose_at_is_in_an_omitted_stretch_records_it_as_a_leading_gap`): `CaptureGap`, one gap of cause `omitted` opening at `at`, the piece starting where it ends; KL-22 names it.
- The two ERROR rows of the fix round's impact run (F15, P10F4-25) were mutants that did not compile (an indent left behind; an `elif` left without its `if`); only the rows changed.

### Neon's re-check of the fix round (2026-12-09, beside Opus; `PASS`, 0 major, 1 minor, 3 notes) — decided by the orchestrator
- Minor: EA-16's Tests row names `test_out_request_inside_aligned_takes_the_instant_and_every_call_that_waits_is_refused_before_any_frame`, which asserts the refusals and the frame count (spec text only, after the gate).
- Note 1: HD-10's Test line named `f1_16b` twice; the duplicate removed.
- Note 2: `sleep`, `wait_until` and `wait_for` inside `aligned()` still advance the Run: they are explicit waits the user asks for, outside the owner's 12-09 decision (which named `result`, `capture`, `pieces`); left as is.
- Note 3: one shipped-server test relies on the finalizer to close the server; left (test hygiene, no failure seen), noted for the next change of that file.
