
<!-- from c1-dispositions.md -->

# C′-1 sub-step review — dispositions (decided by the orchestrator, 2026-12-06)
Reviews: Terra (FAIL, 2 majors), Opus (PASS, 6 minors). All adopted unless noted.

| Source | Finding | Disposition |
|---|---|---|
| Terra M1 | Merge fixture has no graph link; dropping `graph.links` passes T2/T3/PCP07 | Adopted: `full_fragment()` gets a non-empty link; T2/T3 check its body and hash through the entry point; a mutation row drops `graph.links` in the merge. |
| Terra M2 | RS-12a says `connect` takes an optional `session_spec` | Adopted: RS-12a and its Changes row name `connect_session_spec`; `connect` is the `None` case. |
| Terra m1 / Opus m4 | T9 does not observe the input store keeping only declared bytes | Adopted: T9 asserts the store's contents. |
| Terra m2 | T3's second body comparison changes only `extensions` | Adopted: compare full body and hash for each member change (a loop over the four). |
| Terra m3 | Changes row: an ingested id "never" equals a declared id | Adopted: qualify as allocation for a new hash (dedup returns the held reference). |
| Terra note | PCP44 omission | Adopted: add PCP44 if A4's post-dispatch observation can be mutated (delay the first observation); otherwise state why in the report. |
| Opus m1 | design/03:330 says no test covers a Session coercion policy | Adopted: name `sb_45_a_session_spec_reject_beats_the_session_default_warn`. |
| Opus m2 | KC-28 step 2 keeps "(k counts from 0)"; test line names neither new test | Adopted: one numbering rule; name T10/T10b. |
| Opus m3 | design/04:322 cites a test spec 06 does not list; new tests named nowhere | Adopted: every new test named in its rule's *Test:* line. |
| Opus m5 | RS-20 replay "against the same BindingProfile"; Spec now also depends on session_spec | Adopted as text (decided by the orchestrator): RS-20 says a replay is against the same BindingProfile and session_spec; the existing check compares the profile hash; no code replays a Session yet. No code change. |
| Opus m6 | design/14:7, :176 still exclude Sessions | Deferred to C′-2 as planned. |

## Fix-round re-check (Terra alone: text and test fixes) — every disposition closed
- Multi-member combinations (dropping only a second link) are not exhausted: accepted, the merge copies whole members (`session.rs:551`); no per-element logic to mutate.
- RS-20 replay limit: accepted as text; no code replays a Session (decided by the orchestrator). If a replayer is ever built it compares the Spec hash.
- PCP44/PCP47 kills: pending the targeted run (c1fix-mut/run.log).

<!-- from c2-dispositions.md -->

# C′-2 sub-step review — dispositions (2026-12-06)
Reviews: Terra (FAIL, 2 majors), Opus (FAIL, 1 major). Decided by the orchestrator unless marked owner.

| Source | Finding | Disposition |
|---|---|---|
| Opus M1 | A `stop`/`abort` Policy on COMPONENT_ACTION_REFUSED also reacts to the refusals a stop itself causes (drain-time `ezsdr.dispatch`): abort escalates a clean stop, stop adds a false `also` entry | **Owner's decision (pending).** Recommended: keep the single rule, state it in NX-6/RS-26, pin it with `ke_03`'s fixture under the `stop` override (`also == [Stopped{Policy}]`, orderly cleanup). Not in this fix round. |
| Terra M1 | The hot refusal payload copies the check into a `String` on the data thread (RS-32) | Adopted: encode from the borrowed check; a test runs the full refusal-reporting path under the existing allocation counter; a mutation row restores the copy. |
| Terra M2 | No acceptance test puts two components on one Island through the real collector and bound | Adopted: a fixture with two components on one Island, each refusing twice, N=1; assert both first bodies, both counts and that each omission notice names its own row. |
| Terra m1 / Opus m1 | NX-6 says a component `step` error fails with `Internal`; it keeps its own kind | Adopted: correct the text (no code change). |
| Terra m2 | Vision §35 still lists six Kernel kinds | Deferred to landing with the `EventKind` doc: the Vision index (revision row) is also edited by lane 1's #74. |
| Terra m3 | PCP05/PCP06 select only the unit test; E08's end-to-end gate is lost | Adopted: one more row selecting the extended `ke_03` acceptance test for the ending refusal. |
| Terra m4 | NX-6 "counted and reported" needs the cut/bound qualification | Adopted: text. |
| Opus m2 | PCP28's stated reason is wrong | Recorded: dropped because C′-2 does not touch that line. |
| Opus m3 | Island-source check, source and `resolve` written twice in `refusals` and `budget`; each slot holds the view twice | Adopted: one helper, one view per slot. |
| Opus m4 | Duplicate acceptance tests (component_actions.rs:778/:795); the kept ending-refusal unit test is a subset of U1 | Adopted: remove the duplicate and the subset test; retarget any row naming them. |

## Fix round (2026-12-06)
All seven adopted dispositions applied (implementer report). New rows PCP48, PCP50, PCP51; PCP49 (Action clone) tried and removed — the clone removal is untested. Re-check: Opus + Terra (c2fix-*.md).
Follow-up: stage C's `nx_11_the_fake_device_cuts_blocks_where_the_fixtures_assume` (uhd_component_actions.rs:226) failed once in a combined acceptance run (passed 3/3 file reruns, 20/20 alone). Its failure message was not kept; watch it at the gate and in the full mutation run; if it fails again, capture the output and file it (candidate mech: wall-clock-test-oracle).

## Fix-round re-check (Opus PASS; Terra: M1 "not fully closed") — decided by the orchestrator
- Terra M1: closed. The measured window starts after the answers are built and both sides run the same submitter, so the test shows reporting allocates nothing (PCP48 +20 allocations, killed). The removed `action.clone()` is a submission cost on both paths, not an RS-32 breach; untested, noted.
- Opus m4 residue: historical records (plan/phase5/15-amendments.md:85) keep the old test name; records are history, left as is.
- Opus note PCP25 / `ComponentActionRefusedPayload::of`: no production caller remains → leftover (§9 maintainability 4): delete `of` if only tests use it (K1 compares `hot_of` with the serde encoding instead) and drop PCP25, or retarget it to production code.
- Opus m1: NX-6's "refused with NX-6" for a prepare without an Island source: a budgeted component in a device-paced class gets "NX-10" first (lib.rs:242 before :245). Adopted: text.
Minor-only; no further re-check.

## Opus M1 decided by the owner (2026-12-06)
A refusal whose reason is the dispatch freeze (`ezsdr.dispatch`, which only arises after RS-6 step 1) is still dropped, counted on the component's row and reported with COMPONENT_ACTION_REFUSED, but no Policy reaction applies to it: neither the delivered body's reaction nor the drop-escalation flag raised when its body is dropped. Decided from the event's own reason, not from when it is read (no cross-thread timing). One predicate shared by the two sites. Lands as a C′ fix commit.
Follow-up (flaky watch): `uhd_59_a_loss_after_an_overrun_stops_the_run_and_keeps_the_tail` failed once in a full workspace run (T0 timing drift), passed 5/5 alone and on the rerun. With `nx_11_the_fake_device_cuts_blocks_where_the_fixtures_assume` (once), watch at the gate; capture output and file if it repeats.

<!-- from c3-dispositions.md -->

# C′-3 sub-step review — dispositions (decided by the orchestrator, 2026-12-06)
Reviews: Terra (FAIL, 2 majors), Opus (PASS, 4 minors, 3 notes). All adopted unless noted.

| Source | Finding | Disposition |
|---|---|---|
| Terra M1 / Opus m1 | RS-25a says `for_child_run` is already the default; the server still uses `without_feeds` and EA-14 names the feed-stripped profile | Adopted: RS-25a states `for_child_run` as the Kernel's rule for a Session's default child profile, which EA-14 adopts in stage F; EA-14/EA-14a unchanged. |
| Terra M2 | No test puts a removed component at a link's producer end | Adopted: C1 fixture gains `c1.out → rec.in` (or equivalent) and asserts it is removed; a mutation row checks only `to`. |
| Terra m1 / Opus m4 | C2 never asserts the parent's `now` unchanged; its message claims the capture proves the kept edge | Adopted: record and compare the parent's time across `run_child`; correct the message (the kept edge is pinned by C1, not by C2). |
| Terra m2 | "malformed" is broader than the shape check | Adopted as text: the rule leaves a section whose *shape* is not an array of `{before, after}` strings unchanged; identifiers are not validated (plan's SB-39 does that); an entry naming a removed Island on either end is dropped whatever its other end. |
| Terra m3 | Duplicate arm_order entries and two distinct executor bindings not exercised | Adopted: add both to C1's fixture. |
| Opus m2 | `without_feed` in component_actions.rs:885 re-implements `ezsdr_server::without_feeds` | Adopted: reuse it. |
| Opus m3 | The arm_order entry-shape check copies plan's parse (compile.rs:158-169) | Adopted: one shared parser of an arm_order entry used by both, if it stays small; otherwise state in the report why not. |
| Opus n2 | RS-25a's Test line gives the wrong file | Adopted. |
| Opus n3 | Rows "run once in a /tmp copy" | No action: AGENTS §9 allows a debug copy outside the repository; the full remote run settles the rows. |
| Opus n1 | Default child cannot record an output the parent fed from a component | Noted; same as today's `without_feeds`. |

<!-- from m1-dispositions.md -->

# C′ policy-on-drain fix — review dispositions (2026-12-06)
Terra FAIL (2 majors, tests); Opus PASS with 1 major for the owner (premise).

| Source | Finding | Disposition |
|---|---|---|
| Opus M1 | Device-paced: `Stopping` is set (ending.rs:31) before the freeze (ending.rs:274-279); a component's submit in that gap is refused by admission step 2 with `ezsdr.run_state`, not `ezsdr.dispatch`, so the Policy still escalates a client stop | **Owner (premise refuted).** Question asked 2026-12-06. Note: `ezsdr.run_state` also arises before Running (a submission from `start`, pipeline.rs:357), so exempting `ezsdr.run_state` wholesale would also exempt a start-time refusal. |
| Terra M1 | `ke_03` does not observe the Sink's stop mode | Adopted: observe the mode passed to the Sink (orderly) in each configuration. |
| Terra M2 | The non-freeze control does not distinguish abort from stop | Adopted: observe the cleanup mode (abort vs orderly) for each policy. |
| Terra m1 | Drop test checks the flag, not the Run end | Adopted if cheap: one end-to-end assertion; otherwise state why. |
| Terra m2 / Opus m1 | No test pins that a freeze refusal records no `mark_artifact` mark; lookalike checks not pinned | Adopted: a `MarkArtifact` policy case (no mark for a freeze refusal, a mark for another); a check string longer than `ezsdr.dispatch` is not exempt (unit). |
| Terra m3 / Opus m2 | Payload parsers disagree on length; embedded NUL | Adopted: the predicate requires the exact hot layout (same length check as delivery); a malformed payload is not exempt. |
| Opus m3 | NX-6's Test line misses the drop-path test | Adopted. |
| Opus m4 | KC-31 extra rewording | Noted; keep if within the limit and meaning unchanged. |

## Opus M1 decided by the owner (2026-12-06)
Admission step 2: a Session or Module Action refused because the Run has entered its ending (any state after `Running` that ending.rs sets, from `Stopping` on) gets the freeze's check `ezsdr.dispatch` with the text "RS-6: the Run is ending"; a refusal before `Running` (e.g. a submission from `start`) keeps `ezsdr.run_state`. The Policy exemption stays one predicate on `ezsdr.dispatch`. User-visible: a client Action sent while the Run is stopping now gets `ezsdr.dispatch` instead of `ezsdr.run_state` (still refused). Rejected: exempting `ezsdr.run_state` wholesale (also exempts start-time refusals); freezing at `Stopping` (reorders RS-6); a Ceiling.

## Re-check (Opus + Terra): all closed except one minor; no new major — decided by the orchestrator
- Malformed delivered array (bytes after the check's NUL) is decoded/re-encoded and exempted on delivery but not on drop: adopted — `takes_no_reaction` passes the array's raw bytes to the predicate; unit test for that case through the delivered path. Minor; no further re-check.
- design/14:150 still says `ezsdr.run_state` "says the Run is ending": adopted — it now means only that the Run has not reached `Running`.

## Mutation runs (decided by the orchestrator)
- m1b full run: 4473/4474, only phase7/G09. m1c touched rows (186: PCP64–74, D01, D02 and every row on stepping.rs, event.rs, admission.rs, run.rs): 185/186, only G09.
- phase7/G09 had been a COMPILE ERROR, not a survivor, since the Sol fix round (`drain_tagged` returns `Taken`; `escalation()` gone); missed in solfix-mut, m1-mut and m1b-mut. Retargeted to `Taken` and to the frozen-dispatch exemption; alone it SURVIVES again (g09-mut), its known-survivor state.

<!-- from sol-plan-dispositions.md -->

# Stage C′ — Sol test-plan review: dispositions (decided by the orchestrator, 2026-12-05)

Verdict FAIL, 9 majors. Every finding is adopted; none rejected.

| # | Finding | Disposition |
|---|---|---|
| M1 | A7 negative case fails at prepare (KC-9 removes undeclared bytes; responder reads them in prepare) | Adopted. Positive case keeps the real responder; the runtime negative case uses a scripted component that submits a prebuilt `ArtifactRef` without reading it in prepare; count the event by component and kind, check `ezsdr.input` in the payload. |
| M2 | A4/A5 update boundary; `cold` key cannot reach runtime (NX-11 at prepare) | Adopted. Observe after dispatch with operation order as well as timestamp; the `cold` assertion moves to prepare; runtime keeps the undeclared and fixed-key cases. |
| M3 | C2 negative control hits SB-25 before MA-39 | Adopted. Two controls: parent-minus-feed expects SB-25 (stale link placement); a separate fixture with the stale link removed isolates MA-39. |
| M4 | `for_child_run` keeps `ezsdr.arm_order` edges naming a removed Island → SB-39 refuses the child | Adopted; decision: `for_child_run` also drops every `ezsdr.arm_order` entry whose `before` or `after` names a removed Island fragment (`island_<local>`), keeps every other entry, and keeps the section (possibly empty). Other `environment` sections are untouched (opaque, RS-25a). C1/C2 fixtures carry both edges (`radio → island_0` dropped, `radio → rec` kept); a mutation row keeps the dangling edge. RS-25a states it. |
| M5 | A2 passes with a silently suppressed cleanup refusal | Adopted. Assert exactly one counted and delivered `ezsdr.dispatch` refusal in the KE-3 carrier, with the clean stop and no PONG burst. |
| M6 | One Executor on two Islands: event view cached per Executor | Adopted. New test: one native Executor serving I0{a} and I1{b}; each submits a refused Action; assert each delivered source and counter. Mutation row for the cached-view bug. |
| M7 | T10 passes a one-skip allocator; declared IDs reserved after hash dedup | Adopted; decision: every input ID the sealed Spec declares stays reserved for the Run, whether or not hash dedup kept it in `run.inputs`; the allocator probes against the Spec's IDs and the store. Tests: `[input_2:A, input_3:B]` + fresh C → `input_4`; `[foo:A, input_1:A]` + fresh new bytes → not `input_1`. Observe the dispatched `TxBurst.waveform` through a Provider probe. KC-28 step 2 states it. |
| M8 | Hash tests pass a Manifest body that disagrees with its hash | Adopted. Compare the complete canonical body and hash through the public entry point (extensions, policies, inputs included). T11 also asserts distinct Run IDs, `RunKind::Session` and a logged client Action on the Island-free pair; the `None` pair with a placed component is a matching failed-Manifest case. |
| M9 | New acceptance file conflicts with the governance token | Adopted. Simulation cases go in the already-exempt `component_actions.rs`; device-paced refusal uses the existing wrapped Spec carrier. No new raw call outside exempt files. |
| m1 | Mutation oracles (PCP34, PCP18, PCP13) | Adopted. PCP34 split: governance-token deletion is its own row; PCP18 maps to U1; PCP13 names the typed error so serde's own refusal does not mask it. |
| m2 | Diagnostics (T4 rule IDs, T5 rendered SB-22a) | Adopted. T4 asserts the typed error, not a rule ID in every message; T5 matches the rendered `SB-22a` text and the name. |
| m3 | Coercion merge (T7) | Adopted. Initial request + same-Vocabulary coercion override → one requirement at the registered major; a `reject` override on `test.grid` beats the Session default `warn`. |
| m4 | S3 fixture (Mock `stop_tx` keeps the SampleClock; responder params fixed) | Adopted. Use a fixture that proves the clock ended before the Reactor submits; the later successful `SetParameter` uses an explicitly updatable declaration. |
| m5 | Amendment list | Adopted: KC-1 (entry point, parse/merge boundary), KC-28 step 2 (ID allocation, M7), spec 04 event-kind count in its types and test table, spec 14 scope and deferred entries that exclude Sessions addressing components. |

Next: Revision 3 by the implementer; one re-check (Opus high + Terra, risky step) per §9 step 3; what remains goes to failing-first tests and the C′-1 sub-step review.

## Re-check of Revision 3 (Opus high: PASS + 1 major; Terra high: FAIL, 2 majors) — decided by the orchestrator
Every finding below is a fixture or expected-text fix. Under §9 step 3 the plan is not re-checked again; these become failing-first tests in C′-1.
| Finding | Disposition |
|---|---|
| Terra: C2 names a nonexistent `radio` fragment | Adopted: use A0's `a`/`b` consistently in the parent and both controls. |
| Terra: T10b expects a deduplicated ID in `manifest.inputs` | Adopted: assert `input_1 → A` in `manifest.spec.body.inputs`, and E's distinct ID and hash in `manifest.inputs`. |
| Opus: T6/T11b expect MA-39 but correct code gives SB-22d / SB-25 first | Adopted: T6 case 2's profile also drops `exec`; T6 case 1 and T11b drop the component link placement; each control then isolates MA-39. |
| A1 ended-TX-clock counterexample (INFERRED) | Settled by both: not reachable through MockRadio from a Session (`end_tx_clock` runs only at the lifecycle stop, after the dispatch freeze). Dropped; A1 keeps its three deterministic refusals. |
| U8/A9 two Islands on one Executor (INFERRED) | Settled VERIFIED by both (`validation.rs:153-159`, `compile.rs:100-110`); A9 stays. |
| A2 drain refusal count (INFERRED) | Settled by both from the code: one counted, delivered `ezsdr.dispatch`. A2's first run confirms it. |
| N1 transitive order through a removed Island | Adopted as text: no closure; RS-25a's Changes row says an order that held only through a removed Island is not kept. |
| N2 malformed `ezsdr.arm_order` | Adopted: `for_child_run` leaves a malformed section unchanged so the child's `plan` refuses it with SB-39; one C1 sub-assert. |
| N3 more "six kinds" texts | Adopted: design/06 :142 and :223, design/04 :209-210, `policy.rs:52,66` docs. The KL-48 example is the owner's at landing. |
| N4 T11 "after ids and timestamps" | Adopted: compare the named sections (`spec`, `binding`, `effective`, event-counter kinds). |
| N5 A0 instants | Adopted: state the `at` that `radio.send` carries. |
| N6 fourth copy of `island_<local>` | Adopted: one small shared helper used by the four sites. |

<!-- from sol-code-dispositions.md -->

# Stage C′ — Sol code review: dispositions (decided by the orchestrator, 2026-12-06)
Verdict FAIL, 3 majors, 2 minors. All adopted.

| # | Finding | Disposition |
|---|---|---|
| M1 | The ordinary drain takes the ring's bodies, releases the lock, then reads drop tallies and escalation flags separately; a concurrent emission's drop/escalation is attributed to a drain that never took its batch (a dropped refusal's abort outranks an earlier queued stop). Pre-existing in the collector; C′'s refusal policy makes it reachable. | Adopted: take the bodies, the drop deltas and the escalation together under the ring lock, so a batch's queued bodies react before the drops that followed them. Deterministic test with a gate pausing the control drain after it takes the ring, Sol's sequence (DEADLINE_MISS → stop queued, then refusals until a drop with ACTION_REFUSED → abort): the Manifest's primary cause is the deadline miss's stop. Mutation row restores the split read. Recorded in the review record with its mechanism. |
| M2 | A runtime admission check may register on `ezsdr.arm_order`; RS-25a requires the child to keep such a section equal while `for_child_run` edits it | Adopted (decided by the orchestrator): SB-29 — a check registered against one of the Kernel's five reserved sections (`ezsdr.time`, `ezsdr.rf_path`, `ezsdr.capture`, `ezsdr.arm_order`, `ezsdr.events`) is refused at registration (a programming contract: `register` panics with "SB-29: …", as the 23 call sites are code, not user input). No existing check reads a Kernel section (the RF envelope has its own). Test (should_panic) and a mutation row; SB-29's text. |
| M3 | `executor_data_thread.rs` paced Session policy test asserts `Running` after connect while the fixture can emit and stop before connect returns | Adopted: gate the first emission until connect returns, then wait for the policy outcome. |
| m1 | KC-31 omits Executor-emitted Kernel kinds (NX-6) | Adopted: text. The `EventKind` "six" doc stays for landing (schema regeneration after #74). |
| m2 | PCP48 also changes saturation to wrapping | Adopted: PCP48 keeps saturation; the count change stays PCP51's. |

The owner's question on C′-2 Opus M1 (a Policy reacting to drain-time refusals) is still pending and not part of this round.

## Re-check (Opus + Terra): all five closed, no new major
Two new minors from Opus, adopted (decided by the orchestrator; minor-only, no further re-check):
- `missing_session`'s gate-reopening guard is created after connect (executor_data_thread.rs:453): create it before connect so a failing connect or `Running` assertion fails rather than hangs.
- The RS-36 test does not assert where the dropped-events report lands: add the assertion (the drop's notice in the drain that took it).

<!-- from orchestrator-notes.md -->

# Stage C′ — orchestrator's decisions on the test plan's open questions (2026-12-05)
Premises corrected (from the plan): no `record` reaction exists (use `continue`); the default child profile is the server's (`ezsdr-server/src/lib.rs:789`), so M2 gets a Kernel function the server adopts in stage F; the input-id collision `input_<len>` is fixed in C′-1.
- O1 (decided by the orchestrator, within the owner's B1 = A): `ezsdr.COMPONENT_ACTION_REFUSED`, source `Component`, severity Warning, default reaction `continue`, 32-byte hot payload (action kind, violation count, first check name), a counter row per placed component, RS-34a the only limiter. Name and payload are shown to the owner with the KL text at landing.
- O2: refusals while the Run is ending are treated like any other; the `ENDING` constant and NX-6's "recorded nowhere" Ceiling go.
- O3: `SessionSpec {version, graph, inputs, policies, extensions}`, closed, parsed like a Spec; one pure `merge_session_spec`; collisions left to validate/plan/KC-9 (no second implementation).
- O4/O9 (changed from the plan's recommendation): keep `connect`'s signature unchanged and give the session_spec form one entry point that `connect` calls with `None` (replace `connect_explicit` with it), so that no caller changes in C′: `ezsdr-server/src/lib.rs:332` is stage F's and `crates/ezsdr-acceptance/tests/v58.rs` is also edited by lane 1's #74 (AGENTS §9 Parallel lanes: two lanes never edit the same files). `executor_data_thread.rs:401` moves to the new entry point.
- O5: `schemas/session_spec.v1.json` and the payload schemas; `experiment_spec.v1.json` and `schemas/server/*` byte-identical (checked).
- O6: `BindingProfile::for_child_run` in the Kernel (strips feed, Islands, the executor bindings only Islands named, links naming placed components); EA-14's text changes in stage F.
- O8: probing input ids.
- O7 (the owner's: how a refusal appears): asked 2026-12-05 — whether a Session `Command`/`Emit` aimed at a component is refused at admission (the client's Action gets an error; the Session goes on) instead of ending the Session through NX-7. Pending; C′ leaves NX-7 unchanged until answered.

## Revision 2 (2026-12-05)
- Entry point name `connect_session_spec` accepted (decided by the orchestrator).
- governance.rs: lane 1 (work/n74) does not touch it (`git diff --stat origin/main...work/n74`), so the C′ change there does not collide.
- O7 still pending with the owner; NX-7 unchanged in C′.

## O7 decided by the owner (2026-12-05)
A Session `Command`/`Emit` aimed at a component is refused at admission: the client's Action gets an error and the Session continues (same rule as NX-6). It lands as a small step after C′ (refusal at admission, its test, NX-7's text). C′ itself leaves NX-7 unchanged. To be recorded in plan/phase10/00-overview.md with C′'s commit.

## C′-2 (decided by the orchestrator, 2026-12-06)
- `EventKind` doc at event.rs:38 still says "six": fixed at landing, after the rebase onto #74, with the schema regeneration then (schemas/server/* is lane 1's while #74 is open).
- rules.py rename for landing: c2-renames.txt.
