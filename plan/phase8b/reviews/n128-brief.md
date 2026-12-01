# #128 owner decisions
- 2026-11-30 OQ1 (owner, "OQ1は推奨でok"): answers to an Action are never cut — emit_answer(action, event) at the emit site, first per (Action, kind) kept; COMMAND_REJECTED naming its Action, CAPTURE_WRITTEN, REQUEST_REJECTED converted; Action-less COMMAND_REJECTED and every TIME_ERROR bounded.
- 2026-11-30 OQ2 (owner, "推奨でokです"): positions unchanged; omitted events invisible to events()/wait_for; one ezsdr.EVENTS_OMITTED {source, kind} per row at its first omission (sixth Kernel kind, never omitted, default continue).
- 2026-11-30 OQ3 (owner, "軽い案でokです"): an omitted event leaves no mark; NO marks_omitted field on ArtifactRef; the Run-level notice + Manifest counters tell it; KL-48 says an artifact read alone cannot tell.
- 2026-11-30 OQ4 (owner, "推奨でok"): N in BindingProfile environment["ezsdr.events"] = {"delivered_per_source_kind": N}, default 1000, range 1–100000, bad value refused before prepare, N in effect written to the Manifest.
- 2026-11-30 OQ5 (owner, "推奨でok"): CounterRow gains required dropped and omitted (count = delivered + dropped + omitted per row); events.delivered_per_source_kind = N in effect; old-shape Manifest refused.
- 2026-11-30 OQ6 (owner, "ok"): new KL-48 (text as proposed, adjusted for OQ3: no marks_omitted; artifact alone cannot tell; check counters + notice time); KL-46 last sentence → "The Kernel's event list has its own bound: KL-48".
- 2026-11-30 (owner, after the "not told?" question): no live delivery past N (form 1) and no live counters op / wait_for auto-return (form 2): "継続してエラーが出ている時点でもうダメ… 複雑化しすぎるのは良くない". Keep the decided rules; prefer the simpler option in the remaining points.
- 2026-11-30 Fable re-decisions (owner, "両方軽い方向でよいです"): (R1) answers spared only for Actions the Session or the Spec schedule dispatched (Module/component-origin Actions bounded as ordinary events); (R2) late switch TIME_ERROR stays bounded — amend EA-16 (:102,:105), RM-37, session.py:508 docstring, KL-48: past N TIME_ERRORs of the stream, counted only. Orchestrator adopts Fable minors F3–F6 and the §5 missing rows.
- 2026-11-30 U4 (owner, "拒否でいいです"): an ezsdr.events section with no delivered_per_source_kind key (incl. {} and misspellings) or with an unknown member is refused before prepare; an absent section = 1000.


---- brief-design.md

# #128 step 0 — design brief (orchestrator, 2026-11-30)

You draft the AGENTS.md §9 step-0 design for issue #128 in the Ez-SDR v4 repository (`~/local_work/Ez-SDRv4`, branch `main`, commit 2a1e3d78). You are **read-only on the repository**: no edits, no git, no builds that write inside the tree. Write your draft to `~/.cache/ezsdr-fixes/2026-11-30-n128/design.md` (English). Read AGENTS.md first (§3, §6, §9 step 0).

## Goal

A Run's Kernel event list grows without total bound: the coordinator appends every drained event to `Shared.delivered` and every `MarkArtifact` reaction to `marks` for the whole Run, and the Manifest copies both. RS-34's ring (`EVENT_RING_DEPTH`) bounds only what accumulates between two drains. Design the bound.

## Already decided (do not relitigate; say so if evidence refutes one)

- Owner 2026-11-17 (#106 Q1, `plan/phase8/reviews/n106-decisions.md` line 4; draft `n106-design.md` §7 Q1): **bound a Run's delivered events per (source, kind), with the counters exact.** Until then the growth is accepted (KNOWN_LIMITATIONS; find the entry).
- It is on the v4.0 freeze checklist (handoff.md §4, second item): it touches RS-34/35, KC-29a/b, KC-31/42 and the Python `events()` numbering.
- The UHD Module's own Manifest sections already have a per-kind bound (KL-46, #106: first N rows per kind kept, the rest counted in `ezsdr.radio.uhd.record_bound`, N = 1000, env override `EZSDR_UHD_RECORD_ROWS_PER_KIND`, invalid values refused at open). Reuse its shape where it fits; say where the Kernel's case differs.
- Pre-release: breaking changes to schemas, the Python API and fixtures are allowed; no version bumps, no changelog entries (AGENTS §6). Kernel stays small (§3).

## Evidence pointers

- Issue: `gh issue view 128` (body: `stepping.rs:216-232`, `ending.rs:146`).
- Code: `crates/ezsdr-kernel/src/coordinator/{mod.rs,state.rs,stepping.rs,ending.rs}`, `crates/ezsdr-kernel/src/event.rs` (control-path events never dropped, ~667-674), the Manifest writer, `python/ezsdr/session.py:721-736` (`wait_for`, `events(start)`), the server's event reply path (`crates/ezsdr-server`).
- Specs: `design/04-run-and-session.md` (RS-33..35), `design/06-kernel-coordinator.md` (KC-29a/b, KC-31, KC-42), `design/05-module-api.md`, `design/07-radio-model.md`, `design/09-mock-radio.md` (where they cite these), `design/16-easy-api.md` (EA promises), KNOWN_LIMITATIONS.md (KL-46 and the Kernel-growth entry).
- Emitters that grow with time today: RM-11 resumes (`radio.TX_UNDERFLOW`, `TIME_ERROR`), `RX_OVERFLOW`, #126's `LINK_BACKPRESSURE` (once per segment on purpose, `plan/phase8/reviews/n126-brief.md`).

## What the draft must contain (AGENTS §9 step 0)

1. The user-facing contract: what a user (Python client, Manifest reader, a Policy/Reaction author, a Module author) can rely on and what they cannot, stated as short sentences.
2. At least two alternatives, each with the reason it is rejected. Cover at least: (a) first N per (source, kind) kept + exact counts (KL-46 shape); (b) first N and last M kept (the end of a long Run is often what matters); (c) a bound on the Manifest only, memory unbounded; or anything better you find.
3. The questions the design must settle, each answered with a recommendation, at least: what happens to `wait_for` and to the stable index of `events(start)` (KC-29a/b) when an event is not kept; whether a not-kept event still runs its Reactions and Policy (it must still be counted; does it still stop/abort the Run?); whether `marks` are bounded with the events or separately, and what a dropped mark means for artifacts; whether control-path events (never dropped by the ring) are bounded at all; who sets N (Kernel constant, Spec/BindingProfile field, env) and the default, with the arithmetic behind it (memory and Manifest bytes per event, the rates measured in #106's draft); how the Manifest records omitted counts; whether the Kernel's bound and KL-46's Module bound should share one N or one helper.
4. The principles that decide future cases.
5. A check against existing promises: every RS/KC/EA/RM/SC/KL rule or entry the change makes false or must amend, with `path:line`.
6. What the choice makes impossible later.
7. A short list of owner questions — only what a user can see (meaning of the API, Manifest contents, defaults, KNOWN_LIMITATIONS text) — one decision each, with your recommendation and rejected alternatives. Everything else you decide and mark "orchestrator".
8. A rough implementation sketch: files, rule IDs, tests that pin each rule (pure-level tests first), mutation-row candidates, and whether the step is risky in the §9 sense.

Every factual claim carries `path:line` or a command; mark VERIFIED / INFERRED. Keep it as short as the content allows (target ≤ 350 lines). Scope creep is a defect: no other Kernel changes. When done, reply with a 10-line summary and the owner questions.


---- brief-fable.md

# #128 — Fable design review brief (AGENTS.md §9 step 0, after the owner chose the direction)

First line of your reply: the model ID in your system prompt.

You review, adversarially, the direction the owner chose for issue #128 in the Ez-SDR v4 repository (`~/local_work/Ez-SDRv4`, `main` 2a1e3d78). Read-only: no edits, no git state changes, no builds. Write your review to `~/.cache/ezsdr-fixes/2026-11-30-n128/fable-review.md` (English).

Inputs:
- The Opus draft: `~/.cache/ezsdr-fixes/2026-11-30-n128/design.md`.
- The owner's decisions OQ1–OQ6: `~/.cache/ezsdr-fixes/2026-11-30-n128/decisions.md`. **OQ3 departs from the draft: no `marks_omitted` field** — an omitted event leaves no mark and nothing on the artifact says so; the Run-level notice and Manifest counters tell it. Everything else follows the draft's recommendations, including the orchestrator items in draft §8 ("Decided by the orchestrator").
- AGENTS.md (§3, §6, §9), the specs and code the draft cites.

Before you read the draft's alternatives, write your own failure scenarios for a per-(counter row) delivery bound with exact counts, from the goal (a Run's memory and Manifest must not grow with how long a fault lasts) and the code (`crates/ezsdr-kernel/src/event.rs`, `coordinator/{stepping,state,ending,mod}.rs`, `crates/ezsdr-server/src/lib.rs`, `python/ezsdr/session.py`). Then check the chosen direction against them.

Look in particular for:
1. Sequences where the chosen rules give a wrong observable result: a Python call that hangs, returns a wrong value or misses a refusal; a Policy that fails to stop/abort; a Manifest identity that fails; an `events(start)` index that names two events; a data/control-thread race on the shared budget under the `delivered` lock.
2. Whether `emit_answer`'s exemption is sound and minimal: an answer the conversion misses (any other consumer that matches by Action id), an answer that can be forged or can grow without bound, a Module that must but cannot know it is answering.
3. Whether the "event that ends the Run is delivered" rule and the per-(Action, kind) first-answer rule are well-defined under ring drops, concurrent drains and fallback-row folding.
4. Whether something simpler gives the same user contract (fewer new Kernel names or rules), or whether the direction misses a user need. Propose a better alternative only with its concrete sequence and what it removes.
5. Anything in the draft's §6 table (rules to amend) that is missing or wrong, with `path:line`.

Every major finding states a minimal operation sequence and the observable wrong outcome (pseudocode is fine). Mark VERIFIED / INFERRED. Classify findings major / minor / note. Keep it ≤ 250 lines. Reply with a 10-line summary, your model ID, and any point the owner must re-decide.


---- brief.md

# #128 — a per-(counter row) bound on a Run's delivered events (AGENTS §9 step 0 done) — Sonnet alone, step 2: TEST PLAN ONLY

Worktree `<worktree>`, branch `work/n128` (base main `2a1e3d78`). Do not commit, stash, push, reset or switch branch. Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`. **Implementer mode: you alone, no DeepSeek or other model.** Read AGENTS.md (§3, §6, §7, §9) first.

**Read, in this order:** `decisions.md` (the owner's decisions — they bind), `design.md` (Opus draft: §1 contract, §4 rules, §6 amendments, §9 sketch), `fable-review.md` (Fable: F1–F6, notes, §5 table). Where they differ, **this brief and decisions.md win**. The deltas from the draft:

1. **No `marks_omitted`** (OQ3). An omitted event leaves no mark; nothing on `ArtifactRef` changes. Drop the draft's window, the `kc_42_…` test, the window mutation row, the `ArtifactRef` schema changes. Only `schemas/manifest.v1.json` and `schemas/server/reply_frame.v1.json` change shape (Fable §5).
2. **Answers** (OQ1 + R1): `EventSink::emit_answer(action, event)`, **control path only** (no hot-path form). The Kernel delivers the first answer per (Action, resolved kind index — not the kind string; an unknown kind is `ezsdr.unforeseen`) **only when the Action was dispatched by the Session or the Spec's schedule** (`Origin::Session` / `Origin::Schedule`, `coordinator/state.rs:117-121`), replacing the draft's `id < next_action`. A Module-/component-origin Action's answer, a second answer of the same (Action, kind), and an answer naming an unknown id are bounded like any event. Converted sites: UHD `command_rejected` with `Some(id)` (`radio-uhd/src/provider/core.rs:1074-1079`), Mock `reject_action_at` with `Some(id)` (`mock-radio/src/lib.rs:903-909`), capture Sink `REQUEST_REJECTED` and `CAPTURE_WRITTEN` with an action (`sink-capture/src/lib.rs:160-176,371-386`). Answers do not count against N. `emit_answer` is a required trait method (no default); update the three implementors (draft §8).
3. **Late switch `TIME_ERROR`** (R2): stays bounded, no Module change. Amend the text instead: EA-16 (`design/16-easy-api.md:102,105`), RM-37, `python/ezsdr/session.py:508` docstring, KL-48: past N `TIME_ERROR`s of that stream the switch's lateness is counted only. RM-22's `action` field (`design/07-radio-model.md:514`, never set outside tests): note it in your plan; the orchestrator decides set-or-remove after the plan review.
4. **Notice** (OQ2): `ezsdr.EVENTS_OMITTED { source, kind }`, source `kernel`, warning, default `continue`, once per row at its first omission, never omitted, counted in its own row. It **reacts like a delivered event, before the omitted body it stands for, and is the Run's cause if its reaction ends the Run** (F5).
5. **End cause** (F5): the event whose reaction set the Run's end is delivered **when its body was drained** (a ring-dropped body ends the Run with no body, as today). An omitted event that escalates an end is not delivered; KC-32's `also` may name an omitted event (text only).
6. **N** (OQ4): `environment["ezsdr.events"] = { "delivered_per_source_kind": N }`, default 1 000, range 1–100 000, refused before `prepare` (0, negative, non-Int, > 100 000, wrong type); missing key = 1 000. N in effect → Manifest `events.delivered_per_source_kind` (absent when the Run failed before it was read).
7. **Manifest** (OQ5): `CounterRow { source, kind, count, dropped, omitted }`, new fields required (old shape refused). Per row: `count = delivered bodies + dropped + omitted`, **exact** (F3): increment `count` inside the ring's and the control queue's lock; at step 6, under the `delivered` lock, drain and read the counters while holding those locks, and **seal** the list so a later drain appends nothing.
8. **Shared rows** (F4): no new rule; sentences in RS-34a (the fallback row's budget is shared and its notice names the fallback row, not the kind) and KL-29(b) (a ring drop past N is told by the row's `dropped` only).
9. **`count()`** (N4): replace the clone of the whole list on every server reply (`ezsdr-server/src/lib.rs:445-449`) with a length accessor.
10. **No live counters op, no live stream past N, no `wait_for` auto-return** (owner: do not complicate for a Run that is already failing).
11. **KL-48** (OQ6): text as in decisions.md / draft §8 minus `marks_omitted`, plus R1 (answers = to Actions the user or the schedule submitted), R2 (switch lateness), F5 (cause "when its body was drained"), N1 (memory per row at the max N). KL-46's last sentence → "The Kernel's event list has its own bound: KL-48." Also KL-5 and KL-23 workarounds (Fable §5).

**Risk: risky** (KC-29a's index identity; state shared by the data and control drain threads under one lock; a Kernel contract frozen at v4.0). Steps now: write the **test plan** to `test-plan.md` in the work dir, then stop and report. **Do not write production or test code in this run.**

The sequences the plan must cover, each with its expected result (add any the code shows are missing; say so):
- S1 row bound: N = 3, five `(a, K)` → 3 delivered, the notice at the 4th's place, 2 omitted; row `count 5, omitted 2`.
- S2 rows apart: after `(a, K)` floods, the first `(b, K)` and the first `(a, K2)` are delivered.
- S3 answers: a Session Action's `COMMAND_REJECTED` past N is delivered; a 2nd of the same (Action, kind) is bounded; a Module-origin Action's refusal past N is omitted; an unknown id is bounded.
- S4 capture (EA-13, Python `capture`): N = 1, three captures of one recorder all return, `read` serves each.
- S5 submit refusal past N raises `Rejected` (EA-11).
- S6 end cause: fallback row, N `info` then a `fatal` → aborted, the fatal body delivered.
- S7 an omitted event still reacts (an omitted `stop` stops the Run); an omitted `mark_artifact` leaves no mark.
- S8 notice reaction: a Policy maps `ezsdr.EVENTS_OMITTED` to `stop` → the Run stops with the notice as its cause; the notice precedes the omitted body's reaction.
- S9 indices: `events(0)` equals the Manifest's `delivered`; no index for an omitted event; `wait_for([K])` does not return on an omitted K; `wait_for([K, "ezsdr.EVENTS_OMITTED"])` returns the notice.
- S10 exact identity per row under ring drops (depth 8, N = 3) and two emitting threads (data + control); the `EVENTS_DROPPED` row is itself bounded.
- S11 seal: a drain after step 6 appends nothing; the Manifest equals the snapshot.
- S12 N config: every refused value of item 6; missing key → 1 000; N in effect in the Manifest; absent when refused.
- S13 an old-shape Manifest (no `dropped`/`omitted`) is refused.
- S14 hardware/bench audit (AGENTS §9 "Hardware tests and bench values"): every test helper that counts delivered bodies (draft §9 list; also Kernel, Mock and acceptance helpers — Fable N3: search them) fails when the counted kind's row has `omitted > 0` unless the test opts out; bench profiles set N = 100 000; each `#[ignore]` probe that counts bodies gets a FakeDevice rehearsal past N. Give the audit table (test, expectation, still right / fixed / cannot tell).

For each: the test (name, crate, level — pure `DeliveryBound` unit tests first, then Run, server, Python), what it asserts, how it observes it, and the wrong behaviour that fails it. Mutation rows (token anchors for Rust, exact substrings otherwise; draft §9 list minus the window row, plus rows for the Origin check, the kind-index key, the notice's reaction order, the seal, and count-under-lock); list the existing rows to re-anchor (draft §9). One or two asserts per sequence; reuse fixtures. **Bench freeze:** `crates/ezsdr-radio-uhd/tests/hardware.rs`, `tests/common/measurement.rs`, `tests/common/measurement/`, `crates/ezsdr-radio/src/lib.rs`, `crates/ezsdr-radio/src/measurement.rs` may be planned and changed in this branch (it lands after the bench records are placed).

Also list every `design/` text, schema, KNOWN_LIMITATIONS entry and Python docstring the change makes false (start from draft §6 with Fable §5's removals and additions).

Report (Japanese, short): the plan's path, the number of tests per sequence, the mutation rows planned, and every point where the design is unclear or the code contradicts it (with `path:line`).


---- brief-1a.md

# #128 sub-step 1a — the pure delivery bound and the collector — Sonnet alone (no DeepSeek)

Worktree `<worktree>`, branch `work/n128` (base main `2a1e3d78`). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>` (main tree) or `~/local_work/Ez-SDRv4-bench` (the bench runs from it tomorrow). Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`. #128 lands after the bench records are placed; touching bench-frozen paths on this branch is fine.

**Implementer mode: you write production code, tests and mutation rows yourself. Do not launch DeepSeek or any other model.** No self-review round (the orchestrator's Opus + Terra sub-step review follows).

Read: `brief.md` (items 1–11, the design deltas), `decisions.md` (owner decisions; they bind — note U4: an `ezsdr.events` section with no key or an unknown member is refused), `plan-rulings.md`, `plan-dispositions.md` (**all of it, especially "After the one re-check": fix those plan points in `test-plan.md` §3/§4 before you write the matching tests, and add a short §12 "Changes after the re-check" table**), `test-plan.md` (§1 production shape, §3 fixtures, §4.1 B, §4.2 C, §7 rows).

## Scope of 1a (Kernel crate only: `crates/ezsdr-kernel/src/event.rs` and what it needs)
1. The pure `DeliveryBound`: `admit(row, answer: Option<(ActionId, kind index)>, ends_run) -> Deliver | Omit { first }`, answerable-id set, per-row delivered/omitted tallies, `seal()`; rules of brief items 2, 4, 5 and rule B (plan-rulings U20), U14 (a forced cause takes a free slot when there is one). Tests B1–B9 (B3 with "(A,K) again after the row fills → Omit").
2. The collector: `count` incremented inside the ring's and the control queue's lock; a per-row `dropped` total updated together with the per-kind drop delta in the ring-full branch; a tagged drain (bodies with their row and answer tag) with `drain` implemented over it (U7); `EventSink::emit_answer(action, event)` as a **required** trait method, control path only, sharing the control enqueue and root validation with `emit_control`; update the three implementors (`event.rs` view and test sinks, `radio-uhd/src/provider/test_support.rs` `TapSink`: forward and record the route) — their real call sites change in 2; the Kernel's sixth kind `ezsdr.EVENTS_OMITTED` (constant, registered from the existing Kernel kind list, policy default `continue`, warning) — the coordinator wiring is 1b; the snapshot as ONE always-compiled inner fn taking `held: &mut dyn FnMut()` (production passes `&mut || {}`, only the wrapper is `cfg(test)`), reading counters and draining under the ring and control locks, with the seal; `counters()` stays public and takes the locks itself. Tests C1, C2a–c (per plan-dispositions: no second sealing snapshot; a positive witness at the pre-lock point), and any C test the plan lists.
3. Mutation rows for the 1a code (plan §7.1 rows that land here; token anchors, smallest unique text, killer test named in each; no `"kill": "bound"` for accounting rows). Re-anchor existing rows your change moves (plan §7.2: J91/J92, J254, others you touch) and check each still matches exactly once with `rules.py`.

Not in 1a: coordinator stepping/ending/admission/pipeline, the Manifest, schemas, emit sites, server, Python, design texts (1b, 2, 3). Keep the workspace compiling and every existing test green (adjust only tests whose expectation the 1a change makes false, and list them).

## Test quality
Per test: the smallest wrong change it must catch, failing on the named assertion (not a timeout). No new wall-clock-dependent oracle (a bounded wait is an infrastructure timeout only). Pure tests at the pure level. Reuse fixtures.

## Checks (foreground, wait for each to finish)
`cargo fmt --all`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo clippy --workspace --all-targets -- -D warnings`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo test --workspace` (do not load this PC with builds); concurrency tests C2a–c run 20 times (`rdev.py -- cargo test -p ezsdr-kernel <name>` in a loop); `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 2a1e3d78`; new/touched rows via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <lists> sim02:4,sim03:4 <ids>`. Never `mutate.py` locally, never a mutant in the tree. Kill by PID only, never `pkill -f`. Temp files on /tmp. chmod 644 new files. Do not touch failure-mechanisms.md or KNOWN_LIMITATIONS.md.

Report (Japanese, short): diff stat (prod / test lines separately); the plan points you changed (§12); tests added and existing tests adjusted; rows and the remote result; deviations; open questions with `path:line`.


---- brief-1b.md

# #128 sub-step 1b — coordinator wiring, the Manifest, the section reader — Sonnet alone (no DeepSeek)

Worktree `<worktree>`, branch `work/n128`; 1a is the local commit `c8591d78` (base main `2a1e3d78`). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>` or `~/local_work/Ez-SDRv4-bench`. Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`.

**Implementer mode: you write production code, tests and mutation rows yourself. Do not launch DeepSeek or any other model.** No self-review round (Opus + Terra sub-step review follows).

Read: `brief.md` (items 1–11), `decisions.md` (owner decisions bind; U4: an `ezsdr.events` section with no `delivered_per_source_kind` key — `{}` or a misspelling — or with an unknown member is refused; an absent section = 1 000), `plan-rulings.md`, `plan-dispositions.md` (all of it), `dispositions-1a.md` (**"Carried to 1b" binds this sub-step**), `review-1a-opus.md` §(e) (the shape), `test-plan.md` (§1, §3, §4.1 B9, §4.3 R, §4.4 N, §4.5 M, §7, §7.3, §11, §12), and the 1a code in `crates/ezsdr-kernel/src/event.rs`.

## Scope of 1b (Kernel crate; plus whatever the Manifest/schema change forces elsewhere to keep the workspace and the Python suite green)
1. **The first-end attempt** (`coordinator/ending.rs`): an atomic attempt to set the first end with no side effect when it loses; `request` keeps its role for the reaction path. Test B9 (row 57).
2. **One `admit_and_react`** (`coordinator/stepping.rs`) used by `drain_and_react` (after `drain_tagged`) and passed as `admit` to the step-6 and assembly snapshot: rule B (plan-rulings U20) — for each tagged body: stopping body → first-end attempt, then `admit(row, answer, ends_run)`; Deliver → index, mark, reaction as today; Omit → no index, no mark; on the row's first omission the notice is admitted, delivered in order and reacts **before** the omitted body's reaction (and is the cause if its reaction ends the Run); the omitted body's reaction still applies (`request` after the notice). Escalation (`collector.escalation()`) read inside the closure. Nothing re-entrant inside `admit` (no Module call, no `emit*`, no `counters()`, no `drain*`, no `now()`; `at` is read before the `delivered` lock as today). Add `DeliveryBound::is_sealed()` (or a `Verdict::Sealed`) and make `drain_and_react` return **before draining** when sealed (R9c); no coordinator-side copy of the sealed fact. The KC-46 wake counts what was appended (R16a/b).
3. **Seal at step 6 and at assembly from the same function** (U6): the Manifest's list and counters come from one sealed snapshot; remove the live-counters fallback (`ending.rs:145`).
4. **Answerable ids registered at dispatch**, only for `Origin::Session` and `Origin::Schedule` (both schedule dispatch paths: startup batch and agenda), never at admission; `dispatch` takes the origin (U1). Re-anchor the existing rows this moves (plan §7.2: J181, N47S5-110, F01/02/03/05, N110-4/6/11, N111-17 as they apply).
5. **The section reader** (`plan/compile.rs`, `pipeline.rs`): `environment["ezsdr.events"]` read in `plan()` (refusal at Stage::Plan, the `ezsdr.time` precedent `compile.rs:214-240`) and passed to `create_collector`; `KERNEL_SECTIONS` gains it; `create_collector` reuses `EventKind::kernel_kinds()` (no own list). Tests N1 (every refused value of brief item 6 plus U4's `{}`, misspelled key, unknown member; absent → 1 000), R10a–e.
6. **The Manifest** (`manifest.rs`, `ending.rs`): `CounterRow { source, kind, count, dropped, omitted }` with the new fields required; `events.delivered_per_source_kind` = N in effect, present iff the collector was created; regenerate every schema that changes (`manifest.v1.json`, `server/reply_frame.v1.json` if it embeds `CounterRow`) with `EZSDR_UPDATE_SCHEMAS=1`, keep `schema_freeze`/OV-22 and EA-6 green; the `EventKind` doc "five" → "six" with the regeneration. Tests M1, M2 and the identity helper `assert_row_identity` (plan §3: credit to the declared pair if it exists, else fallback; R18 hot vs control envelopes).
7. **Remove every `#[allow(dead_code)]` scaffold 1a added.**
8. Tests R1–R18 as the plan (amended) lists them for the Kernel, with the fixtures of plan §3. Mutation rows of plan §7.1 that land in 1b, plus rows for: the Origin check, the first-end attempt, the sealed early return, the notice's reaction order, the escalation read inside the closure. Lock order `delivered → ring → control → end/also/marks`: audit every reverse acquisition and say in the report that none exists (path:line).

Not in 1b: emit sites (UHD/Mock/capture Sink → `emit_answer`), the server (`Events` reply, `count()`), Python tests and docstrings, RM-22 `action` removal, design texts, KNOWN_LIMITATIONS, the hardware audit (2 and 3). Existing tests whose expectation 1b makes false: adjust and list them.

## Test quality
Per test: the smallest wrong change it must catch, failing on the named assertion (not a timeout). Concurrency tests use witnessed interleavings (plan-dispositions); a bounded wait is an infrastructure timeout only. Pure tests at the pure level; reuse fixtures. Use `~/.cache/ezsdr-fixes/tools/sonnet-review-adversarial.md` on your own tests.

## Checks (foreground, wait for each)
`cargo fmt --all`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo clippy --workspace --all-targets -- -D warnings`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo test --workspace`; timing-dependent new tests 20 times; the Python suite (`PYTHONDONTWRITEBYTECODE=1`, via rdev or the venv `~/.cache/ezsdr-venv` with `EZSDR_SERVER` from this tree); `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 2a1e3d78`; new/touched rows via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <lists> sim02:4,sim03:4 <ids>`. Never `mutate.py` locally, never a mutant in the tree. Kill by PID only. Temp files on /tmp. chmod 644 new files. Do not touch failure-mechanisms.md or KNOWN_LIMITATIONS.md.

Report (Japanese, short): diff stat (prod / test / schema lines); the user-visible shape change (a Manifest `events` section example with a counter row); tests added and existing tests adjusted; rows and the remote result; the lock-order audit; deviations; open questions with `path:line`.


---- brief-2.md

# #128 sub-step 2 — the emit sites, the server, Python, RM-22's unused field — Sonnet alone (no DeepSeek)

Worktree `<worktree>`, branch `work/n128`; 1a = `c8591d78`, 1b = `c7f8ec92` (local commits; base main `2a1e3d78`). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>` or `~/local_work/Ez-SDRv4-bench`. Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`. Bench-frozen paths (`crates/ezsdr-radio/src/lib.rs` etc.) may change on this branch.

**Implementer mode: you write production code, tests and mutation rows yourself. Do not launch DeepSeek or any other model.** No self-review round (Opus + Terra sub-step review follows).

Read: `brief.md` (items 2, 3, 9, 10), `decisions.md`, `plan-dispositions.md` (incl. the Events-reply items), `dispositions-1a.md`, `dispositions-1b.md` (carried items: R7c + row 31, M2), `test-plan.md` (§4.6 E, §4.7 W, §4.8 P, §4.5 M2, §7, §11, §12), and the 1a/1b code (`git -C … log -p c8591d78^..HEAD -- crates/ezsdr-kernel/src/event.rs` for `emit_answer`).

## Scope of 2
1. **Emit sites → `emit_answer`** (answers to an Action; Action-less ones stay `emit_control`): UHD `command_rejected` when its id is `Some` (`crates/ezsdr-radio-uhd/src/provider/core.rs:~1074-1079`), Mock `reject_action_at` when its id is `Some` (`crates/ezsdr-mock-radio/src/lib.rs:~903-909`), the capture Sink's `REQUEST_REJECTED` and its `CAPTURE_WRITTEN` when it has an action (`crates/ezsdr-sink-capture/src/lib.rs:~160-176, ~371-386`). Grep for any other site that answers a named Action (`emit_control` with a payload naming an `action`/`id`) and list it with your call (convert or not, why). Tests E1–E3 (route recorded: `TapSink` routes for UHD, `RouteSink` for Mock and the Sink).
2. **The server** (`crates/ezsdr-server/src/lib.rs`): the `Events` reply returns the suffix and its actual end index from ONE locked read in the Kernel (a `RunHandle` method; `from > len` → empty suffix and `next = len`); `count()` becomes a length accessor (no clone of the list; R7c + row 31); every reply that pairs a suffix with a count uses the same read. Tests W1–W4 (W4: concurrent append between the two former reads and `from > len`, at the Kernel level, plus a server-level test that the server uses it). W3 with the fault spacing of plan-dispositions (1/300/600/900 ms; `count 4, omitted 2`).
3. **Python** (`python/ezsdr/session.py`): docstrings of `events`/`wait_for` (`:721-736`): at most N bodies per (source, kind) are delivered; past N the first omission is told once by `ezsdr.EVENTS_OMITTED`; wait for it too. `:508` (late switch): past N `TIME_ERROR`s of that stream the switch's lateness is counted only. Tests P1–P4 as amended (P1 repeated `capture(0)` at N = 1 with each `Rejected` carrying `sink.REQUEST_REJECTED` and its own id; P2 id check; P4 = Plan-stage refusal → `RunEnded`; check `_client.py` for the termination field name, U23). Python 3.14 venv suite and the Python 3.9 container (handoff §5) both green.
4. **RM-22's `action` field removed** (U13): `TimeErrorPayload.action` and its doc (`crates/ezsdr-radio/src/lib.rs:~746-757`), every constructor (`radio-uhd/src/provider/control.rs:~467`, `tx.rs:~1206`, Mock `lib.rs:~1009, ~1958`, tests `radio_model.rs:~507,543,556`), the `radio/time_error_payload` schema regenerated, the radio schema check; test M2. RM-22's spec text is sub-step 3.

Not in 2: `design/` texts, KNOWN_LIMITATIONS, the hardware/bench audit A (sub-step 3). Existing tests whose expectation this makes false: adjust and list them.

## Test quality
Per test: the smallest wrong change it must catch, failing on the named assertion (not a timeout). No new wall-clock oracle. Use `~/.cache/ezsdr-fixes/tools/sonnet-review-adversarial.md` on your own tests. Watch drop order: a gate or hook guard must open before a Run it blocks is dropped.

## Checks (foreground, wait for each)
`cargo fmt --all`; `python3 plan/maintenance/tools/remote/rdev.py -- cargo clippy --workspace --all-targets -- -D warnings`; also `rdev.py -- cargo clippy -p ezsdr-radio-uhd --all-targets --features uhd -- -D warnings` (the UHD crate's feature build); `rdev.py -- cargo test --workspace`; Python suites (3.14 venv and 3.9 container) with `PYTHONDONTWRITEBYTECODE=1` and `EZSDR_SERVER` from this tree; timing-dependent new tests 20 times; `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 2a1e3d78`; new/touched rows via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <lists> sim02:4,sim03:4 <ids>`. Never `mutate.py` locally. Kill by PID only. Temp files on /tmp. chmod 644 new files. Do not touch failure-mechanisms.md or KNOWN_LIMITATIONS.md.

Report (Japanese, short): diff stat (prod / test / schema / Python); the emit sites converted and those left (with reason); the server reply change; tests added/adjusted; rows and results; deviations; open questions with `path:line`.


---- brief-3.md

# #128 sub-step 3 — the hardware/bench audit, the spec texts, KL-48 — Sonnet alone (no DeepSeek)

Worktree `<worktree>`, branch `work/n128`; local commits 1a `c8591d78`, 1b `c7f8ec92`, 2 `1effd533` (base main `2a1e3d78`). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>` or `~/local_work/Ez-SDRv4-bench`. Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`. Bench-frozen test paths may change on this branch.

**Implementer mode: you write it yourself. Do not launch DeepSeek or any other model.** No self-review round (Opus + Terra sub-step review follows).

Read: AGENTS.md §2 (spec format DA-1, `rules.py`, KNOWN_LIMITATIONS, Vision edits), §9 "Hardware tests and bench values"; `brief.md` (item 11 and the deltas), `decisions.md` (all owner decisions incl. R1, R2, U4, "keep simple"), `design.md` §6 and §8 (KL-48 draft), `fable-review.md` §5 (table removals and additions), `dispositions-1a.md`, `dispositions-1b.md` (N7), `dispositions-2.md` (carried items), `test-plan.md` §4.9 A, §6 audit table, §8 (texts), and the code of 1a–2 (`git -C … log -p 2a1e3d78..HEAD`).

## Scope of 3
1. **Hardware and bench audit (S14, AGENTS §9):** every test helper that counts delivered bodies fails, with a named message, when a counted kind's row has `omitted > 0` unless the test opts out (`events_of` in `crates/ezsdr-radio-uhd/tests/common/`, and any Kernel/Mock/acceptance helper found by a search you report with its exact command); C7 and H4 classification reach their inconclusive/`Err` verdict on a cut row instead of panicking first (A3e/A3f); bench profiles and every `#[ignore]` probe that counts bodies set `delivered_per_source_kind` = 100 000 (including the C7 cells at `crates/ezsdr-radio-uhd/tests/common/c7_cells.rs:~605,~645`, Opus N7); each such probe has a FakeDevice rehearsal in the default suite that books the same boundary past N (one per distinct counting path, D2). Deliver the audit table (test, expectation, still right / fixed / cannot tell) in `test-plan.md` §6.
2. **Spec texts** (normative, DA-1 format for specs already converted: one topic, a few lines, an indented `*Test:*` line naming real tests; no rationale or issue numbers in the rule; a *Changes* row per spec; never renumber; new IDs RS-34a, RS-34b): everything in test-plan §8, design.md §6 minus `marks_omitted`, Fable §5 additions, and the owner's R1/R2/U4 — at least RS-27/28/30/32/33/34/34a/34b/35/36/38 and RS-16 (`design/04`), KC-8/29/29a/29b/31/32/42/45/46 (`design/06`), SB-26 (`design/03`), MA-5/MA-46 (`design/05`), RM-11/RM-22 (remove the `action` field text, `design/07:~233`)/RM-37 (`design/07`), MR-28 (`design/09`), HD-14/HD-16 (`design/10`), UR-30/UR-38 (`design/18`), EA-16 (`:102`, `:105`) and EA-12 if it states the cursor (`design/16`), Vision §29 (`design/vision/05-…:~232-236`) plus a revision-history row in `Ez-SDR_v4_ARCHITECTURE_VISION.md`. Specs 10 and 16 keep their old format (rules.py only checks their markers and long lines do not grow). The comment at `parity.rs:~3352`.
3. **KNOWN_LIMITATIONS.md:** new **KL-48** (English; the owner-approved content of decisions.md OQ6 adjusted for OQ3 — no `marks_omitted`; R1 — answers to Actions the user or the schedule submitted, the first per Action and kind; R2 — a late switch's lateness past N `TIME_ERROR`s is counted only; F5 — the end's cause is delivered when its body was drained; U4 — a section with a missing or unknown key is refused; N1 — memory per row at the maximum N; symptom, when, workaround, evidence with real test names, status `Ceiling (owner, 2026-11-30)`). KL-46's last sentence → "The Kernel's event list has its own bound: KL-48." KL-5's and KL-23's workarounds and KL-29(b) as Fable §5 says. Do not touch `failure-mechanisms.md`.
4. Mutation rows for the audit's guards and rehearsals (token anchors, killer named).

## Checks (foreground, wait for each)
`cargo fmt --all`; `rdev.py -- cargo clippy --workspace --all-targets -- -D warnings` and `rdev.py -- cargo clippy -p ezsdr-radio-uhd --all-targets --features uhd -- -D warnings`; `rdev.py -- cargo test --workspace`; `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 2a1e3d78` (allow it 10 minutes) and `rules.py --self-test`; new/touched rows via `remote_mutate.py` under `simq` (sim02:4,sim03:4). Never `mutate.py` locally. Kill by PID only. Temp files on /tmp. chmod 644 new files.

Report (Japanese, short): the audit table summary (fixed / still right / cannot tell counts, and every "cannot tell" with its reason); the list of rules changed per spec with new IDs; the KL-48 text; rows and results; deviations; open questions with `path:line`.


---- brief-fix.md

# #128 — fix round after Sol's code review — Sonnet alone (no DeepSeek)

Worktree `<worktree>`, branch `work/n128` (local commits c8591d78, c7f8ec92, 1effd533, 20762c70 on main 2a1e3d78). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>` or `~/local_work/Ez-SDRv4-bench`. Work dir `~/.cache/ezsdr-fixes/2026-11-30-n128/`.

**Implementer mode: you alone; no DeepSeek or other model.** Read: AGENTS.md §7, §9; `sol-code.md` (the review); `code-dispositions.md` (what to do — every item binds); `decisions.md`; `test-plan.md` §7.3; the code of the four commits (`git log -p 2a1e3d78..HEAD`), especially `crates/ezsdr-kernel/src/coordinator/{ending,stepping}.rs` and `event.rs`.

Do every item of code-dispositions.md. For M1 and M2 write the failing test first and confirm it fails on the current code (say how in the report), then fix. Mutation rows for each fix (token anchors, killer named). Update test-plan.md (§7.3, §12 a "Changes after Sol's code review" table) and the spec texts the fixes touch (RS-6, RS-30 if needed, RS-34a/34b/35) in DA-1 form.

Checks (foreground): `cargo fmt --all`; `rdev.py -- cargo clippy --workspace --all-targets -- -D warnings` and the `--features uhd` clippy of `ezsdr-radio-uhd`; `rdev.py -- cargo test --workspace`; the Python 3.14 suite; new timing-dependent tests 20 times; `rules.py --base 2a1e3d78` (allow 10 min); new and touched rows (incl. phase7 G09, the M1/M2/m1/m2 rows) via `remote_mutate.py` under `simq` (sim02:4,sim03:4). Never `mutate.py` locally. Kill by PID only. Temp files on /tmp. chmod 644 new files. Do not touch failure-mechanisms.md.

Report (Japanese, short): per item what changed; how M1/M2's tests failed before the fix; rows and results; deviations; open questions with path:line.
