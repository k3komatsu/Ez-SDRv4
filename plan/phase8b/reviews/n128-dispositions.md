# #128 — review dispositions

Raw reviews outside the repository (~/.cache/ezsdr-fixes/2026-11-30-n128/: sol-plan.md, sol-code.md, opus-recheck.md, terra-recheck.md, review-{1a,1b,2,3}-{opus,terra}.md, recheck-*.md). Step 0: Opus draft (n128-design.md), Fable 5.2 review (n128-fable.md), owner decisions (n128-brief.md, top). Every finding below is adopted, fixed, or rejected with its reason; the orchestrator decided all but the owner's points in n128-brief.md.


---- plan-rulings.md

# #128 test plan — orchestrator rulings before Sol's plan review (2026-11-30)
- U20: rule B adopted (an over-budget body is reacted to first; if its reaction sets the end it is delivered, is the cause, no notice; otherwise omitted, the row's first-omission notice is delivered and reacts before the body's reaction is applied).
- U5: N read in plan() (refusal at Stage::Plan) and in create_collector; Manifest records N iff the collector was created — confirmed.
- U6: seal and snapshot at assembly too, from the same function — adopted.
- U7, U10, U11, U12, U14, U15, U16: as the plan recommends.
- D1–D3 (S14 deviations): accepted.
- U13 (RM-22 `action` field never set): decided after this review; leaning remove.
- U4 (ezsdr.events with no key / an unknown member): owner decision pending; plan assumes both refused (ezsdr.time precedent, MA-41).
- §7.3: X1 is a review item (no row); probabilistic rows 17–19, 50, 55 and conditional 33, 39 — reviewer's view wanted.


---- plan-dispositions.md

# #128 — Sol plan review dispositions (orchestrator, 2026-11-30)
All findings of sol-plan.md are ADOPTED (decided by the orchestrator). Specifics:
- C2/R17 (major): fresh collector per forced interleaving; pause an emission (hot, control, answer) at the boundary, seal, release, assert which side of the cut the tagged body and its count land on; R17 requires one observed drain by each caller.
- R9a/R9b/R9c (major): tagged body after step 5 before the step-6 cut; assembly-fallback test parks step 6 before its snapshot; R9c needs a positive signal that the abandoned drain completed.
- S3 (major): both schedule dispatch paths (timed startup Action, later targeted Stop) and an admitted-but-never-dispatched id (after-admission hook) whose cleanup answer must be bounded → answerable ids are registered at dispatch, not at admission.
- S8 (major): race with disconnect_signal winning the end while the drain decides an over-budget fatal; an atomic first-end attempt with no side effects when it loses; R4a also with the notice mapped to stop.
- S14 (major): rehearse C7 classification with a cut row (guard must not panic before inconclusive); A3b cuts TX_UNDERFLOW or TIME_ERROR; A3a expects events_of's named panic.
- Row-identity helper (major): credit each body to its declared pair if it exists, else fallback; pin hot and control fallback events; resolve RS-35's `ezsdr.unforeseen` wording vs the preserved envelope (keep the preserved envelope; fix RS-35 text).
- R10b/P4 (major): Stage::Plan refusal is a failed Run with `ended` (not `refused`); assert empty prepare.reports and zero prepare calls; add a valid-N Run that fails after plan before collector (missing input).
- W3/P3 (major): space faults so accepted blocks separate them; assert four emissions, two omissions; explicit horizons.
- Mutation rows (major): fix killer mappings (50, 32, J74/J75 stay on mark tests, 43 → E1, 45, 04 → B3); witnessed interleavings for 17–19/50; 55 controlled test or documented review check; 33 required; 39 observed via appended count; X1 review check with "no test planned"; no `"kill": "bound"` for accounting rows.
- Minors 6, 7, fixtures, anchors (J254, J91/J92, J181, N47S5-110, 38): adopted.
- U14: a force-delivered cause takes a free slot when its row has one (it is an ordinary delivered body); beyond N it is delivered anyway. Pin with Sol's N=1 sequence.
- U13: REMOVE RM-22's never-set TIME_ERROR `action` field (constructors, RM-22, payload schema, radio schema check together).
- Maintainability: one sealed snapshot for list and counters (no live-counters fallback); tagged drain reused by `drain`; shared control enqueue and root validation for events and answers; per-kind drop delta and per-row drop total updated together; reuse the Kernel kind list.
- NEW (pre-existing defect Sol noted, folded into #128 because it rewrites count()): the server's `Events` reply reads the suffix and `next` separately (`crates/ezsdr-server/src/lib.rs:190-192`); on a paced Run an event appended between them is skipped by a client following `next`. Fix: `next = from + events.len()` (and the same for any reply that pairs a suffix with a count). Add a test that fails on the old code (a hook or a paced Run appending between the two reads; if no deterministic hook exists, a pure test of the reply builder).
- U4: still with the owner; keep both refusals in the plan.
- D4 (#[cfg(test)] snapshot_with seam) and U24 (testing-feature drains_completed/drainer_threads): accepted by the orchestrator. U23: implementer checks _client.py.

## After the one re-check (opus-recheck.md, terra-recheck.md) — orchestrator, 2026-11-30. All adopted; no second re-check (AGENTS §9 step 3). They go into the implementation brief as plan fixes made before the code, failing-first where possible, and checks for the first sub-step review.
- C2a–c (major, both): no second sealing snapshot; after the join read unsealed (`counters()` stays public and takes the locks itself, plus `drain(at)`); a positive witness that the emitter reached the pre-lock point (not a started flag + 100 ms).
- D4 (both): ONE always-compiled inner snapshot fn taking `held: &mut dyn FnMut()`; production passes a no-op; only the wrapper is cfg(test).
- R17 (major, Opus): block the data thread's Sink step while control-side emissions and the control round's drain happen, then release; or require only one completed drain per thread.
- R9a (Opus): the tagged body is the row's first omission with the row already at N. R9b (major, Terra): release the parked drainer and observe a subsequent completed drain appends nothing. R9c (Opus): drains_completed counts a drain that returns early on a sealed list.
- R3f (major, Terra): use the Spec Run fixture (coordinator.rs:5279), fill the row before the cleanup answer.
- Sol 4 race (both): not forceable without a production seam → review check in §7.3 next to X1: "the drain sets the end only through the atomic first-end attempt"; reword R6c; R6c only with an Attached Lease (mod.rs:505-515).
- Events reply (major, Terra): one locked read returns the suffix and its actual end index (`from > len` → empty suffix, next = len); test concurrent append and from > len; a server-level test shows the server uses it.
- R18 (minor, Terra): a hot fallback event is reconstructed with the fallback row's source/resolved kind; a control one keeps its envelope; both credited to fallback.
- B3 (minor, Opus): add "(A,K) again after the row fills → Omit" with a mutation row.
- R16b (minor, Opus): wait for wake_pending == 0, use drains_completed.
- U24 counters gated like start_probe::reach and lock-free.


---- dispositions-1a.md

# #128 1a — sub-step review dispositions (orchestrator, 2026-11-30). Reviews: review-1a-opus.md, review-1a-terra.md. No major.
Fix in 1a now (minor-only → no re-review, AGENTS §9):
- Opus minor-1: counters() computes tallies inside a block holding the locks, maps after; snapshot doc says it converts and admits under the ring lock once per Run.
- Opus minor-2: in emit_scoped move escalate(..) before drop(ring); re-anchor phase7 D02; add a row if a test can kill it (else review check).
- Opus minor-4: rows for (i) SinkView::emit_answer → emit_control (killer: an event.rs test through view() + drain_tagged asserting the answer tag), (ii) EventCollector::emit_answer → enqueue(None, …) (killer C2c), (iii) the notice's count increment (killer C1 / notice test).
- Opus minor-5: plan §7.3 review check: order inside the ring-full branch (drop tallies before drop(ring)).
- Opus minor-6: rename row N128-50.
- Terra minor-2: record in plan §7 that row 09 is subsumed by row 02 (same mutant).
- Opus notes: snapshot doc lists the forbidden calls inside admit (Module call, emit*, counters(), now()); single-consumer assumption in the snapshot doc; policy.rs:68-69 line break.
Carried to 1b (brief): B9 + row 57; Terra minor-1 reuse kernel_kinds() in create_collector (pipeline.rs:470); Opus (e) shape 1–5 (one admit_and_react shared by drain_and_react and the step-6/assembly snapshot; nothing re-entrant inside admit; escalation read inside the closure; DeliveryBound::is_sealed() and drain_and_react returns before draining when sealed; first-end attempt before admit, request after the notice's reaction); remove all #[allow(dead_code)] scaffolding; "five"→"six" with schema regen; Terra's lock-order audit delivered → ring → control → end/also/marks.


---- dispositions-1b.md

# #128 1b — sub-step review dispositions (orchestrator, 2026-11-30). Reviews: review-1b-opus.md (no major, 5 minor, 7 notes), review-1b-terra.md (2 major = test strength, 2 minor). No production correctness defect found.
Fix in 1b now:
- Terra major R17: witness a NON-EMPTY drain by each drainer (block the data thread's Sink step while the control-side emissions and the control round's drain happen, then release; count only drains with appended > 0). If a deterministic witness is impossible, say why and keep it a wiring smoke test with Opus minor-3's comment.
- Terra major R9b / Opus N1: the post-release loop is vacuous (a sealed bound omits everything, event.rs:387-389) → remove it; keep the Manifest half (N128-33). Sticky seal stays pinned by N128-69/N128-73.
- Opus minor-1: store `origin` in `AdmittedAction` (set by admit_with); dispatch reads it; no second parameter.
- Opus minor-2: `events_bound` reads through `BindingProfile::section("ezsdr.events")` (fix the comment if a raw read must stay); same for start_lead_ns only if trivial, else note.
- Opus minor-4 / Terra minor row 32: plan §7 records row 24 unrepresentable, rows 30/32 subsumed (N128-20, N128-67/68); add a row on mint's fallback branch (row 60) killed by R18, or record why not.
- Opus minor-5: re-target phase7 G09 to the property it guarded (collect the stop causes and call `request` after the `delivered` guard is dropped) so kg_02 kills it; run it; if killed, remove phase7/G09 from plan/maintenance/tools/known-survivors.txt; if not, keep it listed and update its reason text.
- Opus N4: add the 1..=100000 range to the schema of `delivered_per_source_kind` if schemars supports it simply (regenerate), else note.
- Opus N6: the small cleanups (let _ = appended; cut_hook vs freeze_hook type; the rs_32 comment; the dead Err branch in create_collector).
Accepted as is: R7c deferred (→ sub-step 2 with row 31), R16b replaced by R16a (wake decided from the same value, paked.rs:68,75,115), N1 location, 12 schema files, Terra minor R16b (Opus shows the wake reads the same count).
Carried: M2 with RM-22 removal (sub-step 2); Opus N7 C7 cells at default N (sub-step 3 audit); N3 counters() visibility (freeze review); N5 note only.


---- dispositions-2.md

# #128 sub-step 2 — review dispositions (orchestrator, 2026-11-30). Reviews: review-2-opus.md (no major, 3 minor), review-2-terra.md (1 "major" = test cannot protect the server's single-read wiring; 1 minor). No production defect.
Fix now (minor-only → no re-review):
- Terra major / Opus minor 1: no deterministic test without a production seam → test-plan.md §7.3 review check beside X1: "every reply that pairs a suffix with an end takes both from one events_with_end (server lib.rs:191,458,547-552)"; record plan row 61 as unrepresentable; re-describe N128-61 as the from > len guard; trim the protocol.rs:1248 comment; add a kernel row on stepping.rs:~570's end (killed by kc_29a, from 12).
- Terra minor / Opus minor 2: session.py docstrings (events/wait_for ~:725-731): the bound and omission apply to ordinary bodies; omitted bodies are counted; "the first refusal or sink.CAPTURE_WRITTEN that answers an Action this Session submitted is always delivered" (not "never omitted"; Kernel rejections are not events).
Not adopted (decided by the orchestrator): Opus minor 3 (RouteSink written twice, test-only, a trait change breaks every copy at compile time; consolidating adds a Kernel testing-surface item).
Carried to sub-step 3: design/07-radio-model.md:233 `action` field text and UR-38 mention; parity.rs:3352 comment; KL-48 must exist in the same landing (session.py cites it).


---- dispositions-3.md

# #128 sub-step 3 — review dispositions (orchestrator, 2026-11-30). Reviews: review-3-terra.md (2 major text, 2 minor), review-3-opus.md (7 minor, 4 notes). All adopted except where noted.
Fix now:
- Terra 1 (major): RS-34a (design/04:~222) states the bound with the RS-34b exceptions (spared answers, the notice row, the drained end cause) — "each later ordinary body".
- Terra 2 (major): a ring drop is counted in the dropped field of the dropped body's own (source, kind) row; EVENTS_DROPPED is a control-path report aggregated by kind and itself bounded. Fix RS-35 (design/04:~226), KL-29(b) (KNOWN_LIMITATIONS:~353: name the RX_OVERFLOW row's `dropped`; "past N EVENTS_DROPPED bodies, one per drain that dropped something"), UR-30 (design/18:~396: a device-reported drop's event is within KL-48).
- Terra 3 / Opus F5: Vision §29 (vision/05:~238): "the first answer per Action and kind … and the drained body that ends the Run are delivered"; qualify "at most N" (spared answers and the notice row).
- Terra 4: KL-48: the notice's `time` is the first omitted body's own time (as RS-34a), not the moment of the cut.
- Opus F1: require_stream_timing (crates/ezsdr-radio-uhd/tests/common/mod.rs:~677-690) reads through `delivered(manifest)` and fails the precondition on Err (or adds events_cut to evidence), + one mutation row; re-run the audit search with `rg -nU '\.events\s*\n\s*\.delivered' crates --type rust` and add it and the result to test-plan §13.
- Opus F2: drop RS-16 and EA-4 from the Changes rows (unchanged rules).
- Opus F3: design/04:~391 "five" → "six".
- Opus F4: remove the assertion at fake.rs:~3450 (cannot fail; pinned by c7_the_session_profile_asks_for_the_counting_bound_unless_it_asks_for_one).
- Opus F6: RM-37 (design/07:~367), EA-16 (design/16:~102,105): "past N radio.TIME_ERROR bodies of the stream".
- Opus F7: KL-23 (KNOWN_LIMITATIONS:~297): "a refusal that names the start()'s Action is delivered (the first per Action); one that names none is within KL-48".
- Opus F8: KL-48: the fallback row's budget is shared by every unforeseen pair; "about 3.7 KB per body (estimated)".
- Opus F10: a one-line comment in each copy of the cut rule pointing to the other (acceptance support/mod.rs:~101 and radio-uhd tests/common/mod.rs:~647).
Accepted as is: Opus F9 (rationale clauses match RS-33/RS-36 style), F11.


---- code-dispositions.md

# #128 — Sol code review dispositions (orchestrator, 2026-11-30). Review: sol-code.md (2 major, 8 minor, notes). All adopted except the last note.
Majors (fix + failing-first test each):
- M1: the assembly cut must not call the Authority's now() again after a timed-out step 6 (RS-8a). Pass the already sampled transition instant (CleanedUp) to the assembly cut; test with a gated clock: step 6 blocks in now(), is abandoned, the CleanedUp read succeeds, the next now() blocks → finish() still returns the Manifest recording the timeout.
- M2: a body delivered by the assembly cut (or by step 6 after step 5 copied the marks) must not lose its artifact mark: finalize artifact marks from the sealed delivery state (after the cut), test: an in-span mark_artifact body arriving after step 5 and before/at the cut appears in the artifact's marks in the Manifest.
Minors:
- m1: the second sealed check in seal_inner is NOT equivalent (Sol's sequence: step 6 paused after its first check, assembly seals, a fatal is enqueued, step 6 resumes): add a test that kills its removal + a row; correct test-plan §7.3 item 6.
- m2: the late-drain test asserts a uniquely tagged post-cut body stays queued (a dequeue-then-discard mutant fails).
- m3: the C7 storm rehearsal runs a real Kernel cut (small N, a shortened resume list), not a hand-set omitted flag; the C7 cell test establishes which condition it exercised.
- m4: the S9 and measurement rehearsals must not depend on the real clock (drive the emissions from the measured operation or use a manual clock).
- m5: RS-34a and the Python docstring describe omission by slots used (a spared answer takes no slot; the drained end cause takes a free one); Python says "counter row" (unforeseen pairs share the fallback budget).
- m6: RS-34b: the answer key is the resolved kind index (not the row's); RS-35: the control path keeps the original kind in the delivered envelope; RS-6: step 6 is the sealed cut, and assembly cuts if step 6 did not.
- m7: Manifest::from_json enforces the range 1..=100000 and the presence rule (delivered_per_source_kind present iff counters are populated); the run_session fixture tests a genuinely empty pre-collector section.
- m8: remove the test-only RowBudget.delivered tally from production (count from tagged deliveries in tests); narrow phase7 G09 to the stop-reaction ordering only.
Not adopted (decided by the orchestrator): the note on two copies of the bench cut predicate (already cross-commented in sub-step 3; sharing needs a support file both crates include — keep).

## After the re-check (recheck-fix-opus.md, recheck-fix-terra.md) — orchestrator
M1, M2 closed (both re-checkers). Fix now:
- Opus 1 (major, pending confirmation): the m1 witness (coordinator.rs:~6611-6616) can fail on correct code under load (the abandoned step-6 thread drops the last Arc<Shared> between the test's two reads). Take the "after" reading on the step-6 thread after its cut returns: add a test-only (cfg(feature = "testing")) hook after `seal` (e.g. in probe_drained) or keep that thread parked after its cut; then run the test 50 times under load (e.g. with REMOTE_CPUS parallel test threads).
- Opus 2 / Terra 1: run.rs:~461-465 rustdoc of CleanupStep says step 5 drains and finalises and step 6 drains "again" — match RS-6 (step 5 does nothing; step 6 is the cut).
- Terra 2: RS-6 (design/04:~141): assembly cuts when no cut was made (not "when step 6 did not complete").
- Opus 4: add a test pinning the EVENTS_DROPPED mark at the cut (an artifact whose span holds the cut instant, or with no map, gets it).
- KL-48 Symptom: "past N ordinary bodies of one counter row (a spared answer takes no slot)" — wording only, as RS-34a.
Accepted: Opus 3 (CleanedUp's own now() predates this; RS-6 claims only the cut reads no clock).


---- landing (2026-12-01)

Rebased onto e02a39d9 (after 8b-2 and #124): conflicts only in Changes rows (both kept), mutations.json (both appended), core.rs (both tests kept) and UR-30 (the #128 sentence with 8b-2's test list). schemas/server/reply_frame.v1.json regenerated: the fix round had changed the CleanupStep rustdoc without regenerating (caught by schema_freeze after the rebase; decided by the orchestrator).
