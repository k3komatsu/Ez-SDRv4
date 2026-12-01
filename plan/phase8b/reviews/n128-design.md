# #128 step-0 design draft — a per-(source, kind) bound on a Run's delivered events

Draft by an Opus subagent (effort max), 2026-11-30, at `main` 2a1e3d78, read-only. It is for the orchestrator to own and take to the owner (AGENTS §9 step 0). Evidence is marked VERIFIED (read in the tree or a file) or INFERRED (arithmetic or reasoning not run).

## 0. Recommendation, and the brief's premises

**Recommendation.** Keep the owner's direction: bound a Run's delivered events per (source, kind), with exact counters. Six refinements make it hold:
- **The key** is RS-33's **counter row**, fixed at `prepare`, not the literal pair.
- **Action answers are spared.** An event that answers an Action is marked so **at its emit site** (`EventSink::emit_answer(action, event)`). The Kernel delivers the first such event per (Action, kind) whatever the row's count, so no Vocabulary kind name enters the Kernel.
- **The cause survives.** The event that ends the Run is always delivered.
- **Every drained event still reacts.** An omitted one gets no index and no mark.
- **The loss is told where readers look:**
  - live, by one `ezsdr.EVENTS_OMITTED` per row;
  - in the Manifest, by per-row `dropped` and `omitted` numbers;
  - on each artifact, by `marks_omitted`.
- **N** sits in a Kernel BindingProfile section `ezsdr.events`. The default is 1 000 and the range 1–100 000. A bad value is refused before `prepare`.

The step is risky in the §9 sense: it changes an identity (KC-29a's index), and two threads update shared state under the `delivered` lock.

| # | Brief premise | Evidence |
|---|---|---|
| P-1 | KL-46's N has an environment override `EZSDR_UHD_RECORD_ROWS_PER_KIND`, refused at open. | **Stale.** F-M3 (`plan/phase8/reviews/n106-decisions.md:14`) replaced Q3's variable (`:6`) with the selector key `record_rows_per_kind` (1–100 000), refused through UR-5 before the device opens (`KNOWN_LIMITATIONS.md:204`). No code reads the variable: `grep -rn EZSDR_UHD_RECORD_ROWS_PER_KIND crates` gives no hit. VERIFIED. |
| P-2 | There is a Kernel-growth KL entry. | None exists, although Q1 asked for a new one (`n106-decisions.md:4`). It is one sentence in KL-46 (`KNOWN_LIMITATIONS.md:203`, its last sentence) plus `design/18-uhd-radio.md:396`. VERIFIED. |
| P-3 | Bound per (source, kind), counters exact. | Holds, with the refinements above. A plain first-N per literal pair fails twice. A view admits any node below its root (`crates/ezsdr-kernel/src/event.rs:278-286`), so the pairs are unbounded. And it would cut the Action answers that three consumers need (§4.4). VERIFIED. |
| P-4 | RS-34's ring bounds only what accumulates between two drains. | VERIFIED: `coordinator/stepping.rs:216-232` appends every drained event and mark for the whole Run, and `ending.rs:146` copies the list. |

## 1. The user-facing contract

**Terms.** *Counted*: emitted (RS-33). *Dropped*: the ring was full (RS-34). *Drained*, then *reacted to* (KC-31). *Delivered*: appended to the Run's list, indexed, kept in the Manifest. *Omitted*: reacted to and counted per row, with no body and no index. *An answer*: emitted with `emit_answer`, naming an Action the Run issued.

**A Python client** (`Session.events`, `wait_for`, `capture`, `submit`) can rely on:
- Indices are positions in the delivered list, as today. Index *i* names one event for the Run and in the Manifest (KC-29a). Every reply's `events` count is the index the next delivered event takes (EA-4).
- `capture`, `request` and `result` work for any number of captures, and a Provider's refusal still raises `Rejected` (EA-11). `read` serves every capture (EA-13). This holds because a capture's `CAPTURE_WRITTEN` or `REQUEST_REJECTED`, and a refusal's `COMMAND_REJECTED` naming the Action, are answers.
- The first N events of each (source, kind) are delivered, so a loop that stops at the first `TX_UNDERFLOW` (KL-46's advice) sees it.
- One `ezsdr.EVENTS_OMITTED { source, kind }` is delivered when a (source, kind) first omits an event.

It cannot rely on:
- Seeing event N+1 of a bounded (source, kind) through `events()` or `wait_for`. A wait for that kind returns `None` at its horizon although the kind recurred.
- A wait that starts after the omission learning of it, unless it also waits for `ezsdr.EVENTS_OMITTED` or reads `events()` from 0.

**A Manifest reader** can rely on:
- `events.counters` is exact. For each row, `count` = its bodies in `delivered` + `dropped` (the ring) + `omitted` (the bound).
- `events.delivered_per_source_kind` is the N in effect.
- An artifact whose `marks_omitted` is empty lost no mark to the bound. Its `marks` are then as complete as today, ring drops aside (KL-29(b)).

It cannot rely on:
- The bodies, times or payloads of omitted events. Only counts survive.
- A per-gap record past N. Together with KL-46's bound on the UHD Module's per-gap rows, no per-gap record survives past N anywhere.

**A Policy author** can rely on:
- Every drained event reacts, so `stop`, `abort` and `also` (KC-32) are unchanged.
- The event that set the Run's end is delivered: `events()` shows what ended the Run (KC-29, `design/06-kernel-coordinator.md:366`).

It cannot rely on a `mark_artifact` reaction to an omitted event leaving a mark.

**A Module author**:
- `emit` and `emit_control` are unchanged, and the Kernel interprets no payload.
- To spare an event that answers an Action, call `emit_answer(action, event)` at that site. The first answer per (Action, kind) is delivered; a further answer of that kind for the same Action, or one naming an id the Run never issued, is bounded like any event.

## 2. What grows today, and the arithmetic

**What grows.** These emit sites recur with time and need no Action. VERIFIED unless marked; found by `grep -rn "emit[a-z_]*(.*kinds::"` over `crates/ezsdr-{radio-uhd,mock-radio,sink-capture}/src` and the `command_rejected(` and `device_failed(` callers.
- `TX_UNDERFLOW`, one per device report (UHD `tx.rs:1440`); `TIME_ERROR`, per dropped Kernel burst and per late part (`tx.rs:1207`, `control.rs:472`), besides per-Action outcomes.
- `RX_OVERFLOW` on the hot path (UHD `rx.rs:857`, Mock `lib.rs:552`); `ALIGNMENT_ERROR` (`rx.rs:802`).
- `LATE_COMMAND`: a missed timed start, restarted (`rx.rs:600-611`). That it recurs while the host keeps missing is INFERRED from the comment at `:602-603`.
- `COMMAND_REJECTED` with no Action id, on device failures of a close, reopen, stop or restart: `tx.rs:600,689,756,909,980`, `rx.rs:343,503,606,623`. That a close failure can recur once per resume is INFERRED.
- `LINK_BACKPRESSURE`, once per segment (Mock `lib.rs:615`, #126); `EVENTS_DROPPED`, once per kind per drain during a storm (`event.rs:513-531`); `PROCESSOR_DEADLINE_MISS`, registered with no emitter today (INFERRED as a future grower).
- The native Executor hands each component a view (`crates/ezsdr-exec-native/src/lib.rs:99-100`). No component in the tree emits, but one that warns per block (the issue's own example) is bounded by its Island's rows. The same grep over the sim-engine, sim, link and hostmem crates found no emitter.

**Sizes (INFERRED).**
- *In memory.* A `serde_json::Value` is 32 B. Each JSON object is a `BTreeMap` whose first insert allocates an 11-slot leaf of about 632 B; `preserve_order` is never enabled (`crates/ezsdr-kernel/Cargo.toml:13`). So:
  - `TX_UNDERFLOW` (3 objects) ≈ 2.3 KB;
  - `TIME_ERROR { late_at_device }` (5 objects) ≈ 3.7 KB;
  - a hot `RX_OVERFLOW` (a 9-element array) ≈ 0.5 KB.

  `n106-design.md:99-102`'s 0.7 KB left out the leaf each object allocates.
- *In the Manifest*, pretty-printed (`crates/ezsdr-server/src/lib.rs:431`): an event ≈ 0.4–0.8 KB at its depth, a mark ≈ 0.2 KB. Measured with `json.dumps(indent=2)` on representative shapes.

**Rows.** VERIFIED: a 2026-11-12 bench Session (one UHD radio with one rx and one tx stream, and one capture Sink) has 37 counter rows. They are `usrp` 10, `usrp/rx/s0` 9, `usrp/tx/s0` 9, `rec` 3, `kernel` 5 and `unforeseen` 1 (`~/ezsdr-bench/2026-11-12/ssh-drop-12314620736e-105254973068062/runs/session-1-0/manifest.json`). By RM-11's sources (`design/07-radio-model.md:121`), time can grow about four rows per rx stream, two per tx stream and two Kernel rows: 8 in that Session.

| Rate | Today, per tx stream | Bounded at N = 1 000: that Session's 8 rows / all 37 rows |
|---|---|---|
| Measured: 14 resumes per 300 s (KL-46) | ≈ 0.6 MB/h memory | ≤ 30 MB / 137 MB memory; ≤ 6.4 MB / 30 MB Manifest; N reached after ≈ 6 h |
| Worst: 100 resumes/s (`n106-design.md:42`) | ≈ 1.1 GB/h memory, 0.25 GB/h Manifest | same ceiling; N reached after 10 s |

Other costs:
- **Peak memory at cleanup** is about twice the above. The assembly clones the list (`ending.rs:146`). The server builds the text (`lib.rs:431`) and also sends the Manifest in `finished` (`lib.rs:387`).
- **`count()`** clones the whole list on every reply (`lib.rs:445-449`): about 24 MB per reply at 8 full rows. The bound caps this. A length accessor would remove it, but that fix is out of scope.
- **KC-42.** An artifact with no map, or whose conversion fails, gets every mark (`ending.rs:317-331`): at most about 8 000 × 0.2 KB ≈ 1.6 MB for each such artifact. Captures have maps (SC-30).
- **Answers** grow with the Actions, as the action log does (RS-15).

Bench Runs (60–300 s at the measured rate, `n106-decisions.md:4`) stay far below N.

## 3. Alternatives

| Option | Verdict | Reason |
|---|---|---|
| **R.** First N per counter row; answers spared per emit site; the end's cause delivered; a one-time notice; per-row numbers | **Recommended** | Memory is fixed at `prepare` (rows × N) plus what grows with the Actions. Indices stay append-only. Reactions stay exact. |
| (a) KL-46's shape on literal pairs, no exemption | Rejected | The key set is unbounded (`event.rs:278-286`; the fallback row already folds unforeseen pairs, `event.rs:551-569`). Capture 1 001 of one recorder times out (`python/ezsdr/session.py:434-457`). Refusals vanish from `submit` (`lib.rs:457-489`, EA-11). `read` refuses the capture (`lib.rs:390-403`, EA-13). |
| (h) A per-kind `bounded: false` flag on `EventKindDecl` | Rejected | A kind cannot be split by emit site. UHD's `COMMAND_REJECTED` also reports device failures with no Action (§2), some recurring, and `TIME_ERROR` and `LATE_COMMAND` mix per-Action and per-fault sites. A flag on the whole kind either lets those grow or cuts answers. The obligation would be the Vocabulary's, unchecked by the Kernel. |
| (f) An `action` field in the Event envelope | Rejected | Changes RS-31's document and the Vision's envelope (§29). `emit_answer` gives the same per-site mark without a schema change. It still meets MA-46 (`design/05-module-api.md:335`), whose fixed documents are the Plugin's: a Plugin event stream frames `(ActionId, Event)` from fixed schemas, as it must already frame hot-path records, which are not `Event` documents (RS-32). VERIFIED by reading MA-5, MA-6 and MA-46. |
| (b) First N plus last M | Rejected | Eviction moves positions. These all treat an index as a position: `_waited` (`session.py:731`), `request`'s `start` (`:422`), the server's `scanned` (`lib.rs:119,395`), `submit`'s `from` (`lib.rs:180`), KC-29a. The end of a Run is told by the termination and the delivered cause. |
| (c) Bound the Manifest only | Rejected | Memory is the failure (§2: ≈ 1.1 GB/h at worst), and `count()` grows with it. |
| (d) One Run-wide N | Rejected | A flood uses up the budget and hides a later rare kind (#106 rejected the section-wide N for this reason). |
| (e) A global sequence with holes | Rejected | It changes EA-4's count, Python's cursors and every reply, and still cannot return an omitted body. |
| (g) Coalesced summaries, or bodies streamed to disk | Rejected | New payload schemas; disk still grows; file I/O in the Kernel (#106 (iii), (iv)). |

## 4. The questions, each with a recommendation

**4.1 The key** (orchestrator). The counter row of RS-33. Unforeseen pairs share the fallback row, so a Module cannot mint budgets. Rows are fixed at `prepare`, so the state is one integer per row.

**4.2 The rule (RS-34a).** Taken in delivery order under the `delivered` lock (KC-31), a drained body is delivered when it is any of:
- among the first N bounded bodies of its row (answers do not count against N);
- an answer, the first per (Action, kind), naming an id the Run issued (`id < next_action`, `state.rs:228,343-347`);
- the event whose reaction set the Run's end (KC-32's first request; at most one per Run);
- the notice.

Otherwise it is omitted.

**4.3 An omitted event.** It reacts as before. The rule that the end's cause is delivered matters because the fallback row mixes kinds, and an unregistered kind reacts by each event's own severity (`policy.rs:162-165`). So N `info` events and then a `fatal` one still abort the Run, and the fatal body is kept (orchestrator). Compared with today's ring drop:

| | Ring drop (RS-34, RS-36) | Bound omission (RS-34a) | Why |
|---|---|---|---|
| Reaction | none per body; an escalation flag for `stop` or `abort` | full, per body | the body is in hand |
| Mark | none (KL-29(b)); the drain's `EVENTS_DROPPED` marks the artifacts open then | none; the kind goes into `marks_omitted` of the artifacts whose span meets the kind's omitted window | a drop is momentary; the bound lasts the rest of the Run, so a one-time mark cannot reach later artifacts |
| Index, `wait_for` | none; not seen | none; not seen | the same |
| Live notice | `EVENTS_DROPPED` per drain | `EVENTS_OMITTED` once per row | the same purpose |
| Manifest count | row `dropped` (new) | row `omitted` (new) | the identity no longer leans on `EVENTS_DROPPED` bodies, now bounded too |

**4.4 What is never omitted** (owner OQ1). Answers, classified per emit site. This step converts the sites that consumers read (VERIFIED):
- UHD `command_rejected` when its `id` is `Some` (`core.rs:1074-1079`; callers `control.rs:272-408`, `tx.rs:1213,1255`).
- Mock `reject_action_at` when its `id` is `Some` (`lib.rs:903-909`).
- The capture Sink's `REQUEST_REJECTED` (`crates/ezsdr-sink-capture/src/lib.rs:160-176`).
- Its `CAPTURE_WRITTEN` when its `action` is `Some` (`:371-386`).

EA-11 uses only refusals that name a dispatched id (`lib.rs:481-489`), and `Rx.result` uses only answers that name its own id (`session.py:453`). The sites with no id stay bounded; they are device failures no consumer reads.

The one `CAPTURE_WRITTEN` with no id is the output's own capture. It is queued at `prepare` (`ezsdr-sink-capture/src/lib.rs:435-437`, once per Run; requests come in at `:183`). Since answers do not count against N, its row's bounded budget holds at most that one body, so EA-13's `scan()` (`lib.rs:390-403`) still sees every URI. VERIFIED.

KL-46 bounds the Module's `rejected` rows for the same refusals. Those rows are read only from the Manifest; this event is read live by `submit`. Whether a per-Action `TIME_ERROR` (a switch's `send_asap`, `design/16-easy-api.md:102`) also becomes an answer is the Provider's choice and is left out of this step. Past N it is counted only.

**4.5 Index, `wait_for`, `events(start)` and Python numbering** (owner OQ2). The list stays append-only.
- KC-29a's index remains a position. KC-29b matches only delivered events. Python's `_waited`, `request`'s `start` and the server's cursors keep working.
- **The notice**, `ezsdr.EVENTS_OMITTED`:
  - source `kernel`; the time is the first omitted body's own time; severity warning;
  - payload `{ "source", "kind" }`, naming the row;
  - default reaction `continue`;
  - delivered in order at that body's place, never omitted, and counted in its own row.

  It becomes the Kernel's sixth kind; KC-8 plans `(kernel, EVENTS_OMITTED)`, and RS-33 guarantees it as it guarantees `EVENTS_DROPPED`.
- **Why a notice.** The event list is live (KC-29a/b, EA-12) and Python has no live counters. KL-46's "no event announces an omission" held because the Module's rows are read only from the Manifest. The Vision asks that queue loss be observable (`design/vision/05-coherence-calibration-and-runtime-semantics.md:232`).

**4.6 Marks** (owner OQ3). Marks are bounded with the events: only a delivered event records one (KC-31).
- **The window.** For each kind, the Kernel keeps the window [first, last] of its omitted would-be marks, in primary-root ticks. Each instant is converted and floored as KC-42 does for a mark; a failed conversion widens the window to every artifact.
- **The flag.** At step 5 an artifact lists the kind in `ArtifactRef.marks_omitted` when it **may** have lost such a mark: its span `[first, end)` meets the window, it has no map, or its conversion fails (KC-42's conservative rule). The window is one per kind over all sources, so during a sustained flood every later artifact is listed, faulted or not.
- **Storage.** Memory is O(kinds). The field defaults to empty, because Python builds an `ArtifactRef` by hand under `deny_unknown_fields` (`session.py:128-138`). It is skipped when empty, so Specs that embed an `ArtifactRef` keep their canonical form and hash (RS-45).
- **What it buys over the notice alone.** The notice's time already gives the cut at Run level. The field adds an answer on the `ArtifactRef` itself, plus the window's `last` edge. Without either, a TX fault on an RX capture opened after the bound leaves `marks` empty, and the capture's ContinuityMap does not show TX gaps.

**4.7 Control-path events** (orchestrator). They are bounded like hot-path ones. "The control path never drops a body" (`event.rs:664`) stays true of the ring. The largest growers (`TX_UNDERFLOW`, `TIME_ERROR`) are control-path events (RM-11).

**4.8 `EVENTS_DROPPED`** (orchestrator). It is bounded like any row, since it grows once per drain during a storm. RS-35's identity moves into per-row numbers, so no omittable body carries accounting. RS-34's per-kind delta stays, for the live notice. A per-row running total, `dropped`, is added in the ring-full branch (`event.rs:583-594`): one relaxed atomic, no allocation (RS-32).

**4.9 Who sets N** (owner OQ4). Each candidate home, checked against F-M3's reasons:

| Home | Per Run | In the Manifest | Works when the server is not the user's child | Refused before the Run | Verdict |
|---|---|---|---|---|---|
| **`environment["ezsdr.events"] = { "delivered_per_source_kind": N }`**: a fifth Kernel section (SB-26, `design/03-spec-and-binding.md:274`), next to the recording knob `ezsdr.capture` | yes | yes: the binding body and `events.delivered_per_source_kind` | yes | yes, before `prepare`, where the other Kernel sections are read (`crates/ezsdr-kernel/src/plan/compile.rs:156,195,214`) | **Recommended** |
| A Kernel constant | no | yes | yes | n/a | Leaner, but N cannot be raised without a rebuild for a long Run, or for bench probes that classify bodies by payload (`crates/ezsdr-radio-uhd/tests/common/measurement/h4.rs:327`) |
| An environment variable | no | only if written | no (F-M3) | at open | Rejected by F-M3 |
| A Spec field | yes | yes | yes | yes | A Session's Spec is implicit (SB-22c, `design/03-spec-and-binding.md:209`), and recording is not intent |
| KL-46's selector key | yes | yes | yes | yes | The Kernel keeps a selector opaque (RS-25a, `design/04-run-and-session.md:198`) |

The default is 1 000 and the range 1–100 000, as in KL-46. A value that is 0, negative, not an `Int` or above 100 000 is refused, never defaulted. 1 000 because:
- users remember one number for both bounds;
- it takes about 6 h to reach at the measured rate;
- the Manifest stays at most about 6 MB for a one-radio Session (§2).

**4.10 The Manifest record** (owner OQ5).
- `CounterRow` becomes `{ source, kind, count, dropped, omitted }`. The new fields are required, so a Manifest of the old shape is refused, not read as zeros (invariant 39).
- `events.delivered_per_source_kind` is written for every Run that read the section. It is absent, as `execution_class` is without a plan, when the Run failed before that point (RS-11a) — including when the section itself was refused.
- The counters and the per-row tallies are read together at step 6, under the `delivered` lock.
- This is an envelope change, because the Kernel writes no section (KC-45).

**4.11 KL-46** (orchestrator). No shared N and no shared helper.
- **N.** The Kernel cannot read a selector (RS-25a), and the units differ: event bodies per counter row against Module rows per string kind.
- **Helper.** UHD's `Bounded` (`crates/ezsdr-radio-uhd/src/provider/core/records.rs:33-70`) is string-keyed with a 64-kind cap. Exporting it would freeze a utility type into the Kernel surface (OV-23).
- **What they do share:** the default, the range and the principles (§5).

## 5. Principles that decide future cases

1. **Count first, react always, bound only delivery.** RS-33's count and KC-31's reaction never depend on the bound.
2. **A Run's records grow with what was asked for, never with how long a fault lasts.** Memory is rows × N, fixed at `prepare`, plus the answers to Actions (#106 principle 1).
3. **Positions never move.** The delivered list is append-only.
4. **A loss is told live, in the Manifest and on the artifact.** The one-time notice and the Manifest's numbers are never omitted. Per-drain notices (`EVENTS_DROPPED`) may be, and their counts live in the numbers.
5. **Exemptions are decided per emit site, enforced by the Kernel, and name no Vocabulary kind.** An answer is spared once per (Action, kind).
6. **The cause survives.** The event that ends the Run is delivered.
7. **One number for users.** The Kernel and KL-46 share a default and a range, in separate homes.

## 6. Promises the change makes false or must amend

| Where | Today | Amend |
|---|---|---|
| RS-27, RS-28 (`design/04-run-and-session.md:205,207`); §4 Types (`:77-78,89,91-93`); the §7 row `rs_28_policy_defaults_table` (`:386`) | five Kernel kinds; `CounterRow { …, count }`; `ArtifactRef` | six kinds (`EVENTS_OMITTED`: continue, warning); `dropped` and `omitted`; `marks_omitted` |
| RS-30 (`:211`) | a mark for every `mark_artifact` | delivered events only; `marks_omitted` |
| RS-32 (`:216`); MA-5 and MA-46 (`design/05-module-api.md:107,335`); RM-11 (`design/07-radio-model.md:121`); MR-28 (`design/09-mock-radio.md:186`); HD-14 and HD-16 (`design/10-host-data-path.md:55,67`) | `emit` and `emit_control`; "every radio event … `emit_control`" | `emit_answer`; a refusal or capture answer naming its Action uses it |
| RS-33 (`:218`) | guarantees the fallback row and `(kernel, EVENTS_DROPPED)` | also `(kernel, EVENTS_OMITTED)` |
| RS-34 (`:220`); new **RS-34a** and **RS-34b** | the ring only | the delivery bound, and what is never omitted. RS-37 and RS-32a are not reused. |
| RS-35 (`:222`) and the §7 rows (`:374,392`) | counters total = delivered bodies + Σ `EVENTS_DROPPED` counts; "every `EVENTS_DROPPED` is delivered" | per row: count = delivered + dropped + omitted; the row text holds within N |
| RS-36 (`:224`) | "reacted to when it is delivered" | "when it is drained" |
| RS-38's tree (`:284`) | `events { counters, delivered }` | the N in effect; per-row `dropped` and `omitted` |
| KC-8 (`design/06-kernel-coordinator.md:223`); `:142`; the public surface (`:194-200`, "the three constants") | five kinds; three constants | six kinds; four constants (the default N) plus its line in `tests/kernel_surface_allow.txt`. The trait method needs no line, because the list has one line per module-level item (`:3-5`). |
| KC-29a, KC-29b (`:368,370`) | delivered = appended | an omitted event takes no index; `wait_for` does not see it |
| KC-31 (`:385`) | appends every drained event; marks each `mark_artifact` | delivery within RS-34a; a reaction for every drained event; marks for delivered events only |
| KC-42, KC-45 (`:422,429-431`, the Kernel payloads list) | marks only | `marks_omitted`; the new fields; the `EVENTS_OMITTED` payload |
| KC-46 (`:438`) | wakes when the drain "delivered at least one event" | the letter is unchanged; the count becomes the number appended (`paced.rs:68-76`) |
| SB-26 (`design/03-spec-and-binding.md:274`) | four reserved section names | five (`ezsdr.events`) |
| UR-30 (`design/18-uhd-radio.md:396`) | "the Kernel's own delivered events are not bounded by this" | point to RS-34a: a drop's event is delivered within that bound and always counted |
| EA-16 (`design/16-easy-api.md:112`); docstrings (`python/ezsdr/session.py:721-736`) | the events delivered | at most N per (source, kind); wait for `ezsdr.EVENTS_OMITTED` too. EA-4, EA-11, EA-13 and EA-17 stay true through RS-34b. |
| Vision §29 (`design/vision/05-…:236`), plus a row in the index | "every counter equals the delivered bodies plus the reported drops"; five kinds | "…plus the drops and omissions the Manifest reports"; six kinds |
| KL-46 (`KNOWN_LIMITATIONS.md:203`); KL-29(b) (`:353`); new **KL-48** | "The Kernel's delivered events and marks are not bounded" | point to KL-48; KL-29(b) names omitted events too |
| Schemas: `artifact_ref`, `action`, `action_template`, `dispatched`, `experiment_spec`, `manifest`, `sink/capture_written_payload`, `server/reply_frame` (every file that embeds `ArtifactRef` or `CounterRow`) | — | regenerate; `schema_freeze` stays green |
| Code comments: `policy.rs:51,68`, `event.rs:38,83-92`, `pipeline.rs:470-476` | "five" | six |

KL-13 (`:134`) stays true: resumes are counted by `stats.tx_resumes`, not by events.

## 7. What the choice makes impossible later

- **Omitted bodies cannot be recovered.** A per-event analysis of a long flood needs N raised before the Run. With KL-46, no per-gap record survives past N (`n106-design.md:285-287` foresaw this).
- **Index semantics cannot change after the freeze.** A sequence with holes, or keeping the last M, would change KC-29a and EA-4 incompatibly.
- **N is part of the BindingProfile.** Raising it changes the binding hash, as `record_rows_per_kind` does: a replay against the original profile reports `ReplayDivergence` (RS-20), and RS-45's comparison treats the two Runs as different.
- **These names become frozen Kernel surface at v4.0:** `emit_answer`, `EVENTS_OMITTED`, `dropped`, `omitted`, `marks_omitted`, `ezsdr.events`. Removing any of them is a Kernel major.
- **The bound counts bodies, not bytes.** A Module that floods large control payloads costs more per body; a byte budget would be a different rule.

## 8. Owner questions (one decision each)

**OQ1 — Which events are never cut.** *Recommend:* an event that answers an Action is never cut. Its Module marks it at the emit site, and the Kernel delivers the first per (Action, kind). This step marks the refusal that names its Action (`radio.COMMAND_REJECTED`) and a capture's `sink.CAPTURE_WRITTEN` and `sink.REQUEST_REJECTED`. A device-failure `COMMAND_REJECTED` with no Action, and every `TIME_ERROR` (a late switch's included), are bounded. *Rejected:*
- no exemption: capture 1 001 times out, and EA-11 and EA-13 break;
- a flag per kind: it cannot separate per-Action from per-fault sites of one kind;
- an Action field in the Event envelope: a schema change for the same effect.

**OQ2 — What a live reader sees past N.** *Recommend:* positions as today; `events()` and `wait_for` do not see omitted events; one `ezsdr.EVENTS_OMITTED { source, kind }` (the Kernel's sixth kind, never omitted, default `continue`) at each (source, kind)'s first omission. *Rejected:*
- no notice: a `wait_for` loop silently returns `None` (the list is live, unlike KL-46's rows);
- a global sequence with holes;
- first N plus last M.

**OQ3 — Marks.** *Recommend:* an omitted event leaves no mark, and each artifact lists in `marks_omitted` the kinds whose omitted marks **may** fall in its span (one window per kind, conservative). Empty `marks_omitted` then means the bound took nothing from that artifact. *Rejected:*
- the notice alone: its time gives the cut at Run level, but an `ArtifactRef` read alone looks clean, and there is no `last` edge;
- complete marks: unbounded, and multiplied across artifacts;
- a notice that marks: it reaches only the artifacts open at that instant.

**OQ4 — N.** *Recommend:* `environment["ezsdr.events"] = { "delivered_per_source_kind": N }`, default 1 000, range 1–100 000, refused before `prepare`, with the N in effect in the Manifest. *Rejected:*
- a Kernel constant: no per-Run override, F-M3's reason;
- an environment variable: F-M3;
- a Spec field: a Session has no Spec to set it in;
- KL-46's selector key: opaque to the Kernel.

**OQ5 — The Manifest record.** *Recommend:* per counter row, `dropped` and `omitted`; and `events.delivered_per_source_kind`, the N in effect, in every Run that read the section. *Rejected:*
- one `omitted` for both causes: it cannot tell "raise N" from "the event path overloaded";
- a separate list in KL-46's `record_bound` shape: it duplicates the complete counters table.

**OQ6 — KNOWN_LIMITATIONS.** *Recommend:* a new entry, with KL-46's last sentence replaced by "The Kernel's event list has its own bound: KL-48". *Rejected:* folding it into KL-46, which is the UHD Module's entry; this bound applies to MockRadio and every Module.

> **KL-48 A Run delivers the first events of each source and kind, not all of them.**
> - **Symptom:** past N events of one (source, kind) (N = 1 000 by default), later ones are counted, not delivered: `events()`, `wait_for` and the Manifest's `events.delivered` do not hold them. `events.counters` gives each row's exact `count`, `dropped` and `omitted`, and one `ezsdr.EVENTS_OMITTED` tells the moment. An omitted event marks no artifact. An artifact that may have lost such a mark lists the kind in `marks_omitted`.
> - **When:** a long Run with a recurring fault: a repeat that keeps dropping and resuming (KL-13), or receive overflows. Never left out: an answer to an Action (a refusal naming it, a capture it asked for), `ezsdr.EVENTS_OMITTED`, and the event that ended the Run.
> - **Workaround:** set `delivered_per_source_kind` (1 to 100 000) in the profile's `ezsdr.events` before a long Run; count with `events.counters`; wait for `ezsdr.EVENTS_OMITTED` alongside the kind you wait for.
> - **Evidence:** RS-34a, RS-34b, KC-29a/b, KC-42; the tests of §9; #128.
> - **Status:** Ceiling (owner, date).

**Decided by the orchestrator** (the owner may reverse any of these): 4.1, the key; the end's cause is delivered; 4.7, 4.8 and 4.11; the bound is applied in the coordinator under the `delivered` lock, with the collector returning each body's row and answer tag; answers do not count against N; the window is kept per kind; the wake counts what was appended; the `CounterRow` fields are required; `marks_omitted` defaults to empty and is skipped when empty; `emit_answer` is a required trait method with no default, so a wrapper cannot silently lose answers. There are three implementors to update: `event.rs:626`, `event.rs:649` and `radio-uhd/src/provider/test_support.rs:196`; #128 lands with `mech: none — a growth bound, not a defect`.

## 9. Implementation sketch

**Files.**
- `crates/ezsdr-kernel/src/event.rs`: `EventSink::emit_answer`; the control queue carries the answer tag; bodies drained with their rows; per-row `dropped`; the notice kind; `CounterRow`.
- `src/coordinator/stepping.rs`: the decision, marks, the end's cause, the notice.
- `state.rs`: `Delivered { events, bound }` under the one lock.
- `pipeline.rs`: read `ezsdr.events`; the six kinds of KC-8.
- `ending.rs`: `marks_omitted`, the counters merge, the N in effect.
- `mod.rs`: the `pub const` default.
- `manifest.rs`: `EventsSection` and `ArtifactRef`.
- `policy.rs`: six kinds.
- `binding.rs:118`.
- Emit sites: UHD `core.rs:1074-1079`; Mock `lib.rs:903-909`; `ezsdr-sink-capture/src/lib.rs:160-176,371-386`. `TapSink` (`radio-uhd/src/provider/test_support.rs:196`).
- `python/ezsdr/session.py`: docstrings.
- The schemas of §6, the design texts of §6, and the Vision's index row.

**Rule IDs.**
- New: RS-34a and RS-34b.
- Amended: RS-27, RS-28, RS-30, RS-32, RS-33, RS-35, RS-36, RS-38, KC-8, KC-29a, KC-29b, KC-31, KC-42, KC-45, SB-26, MA-5, MA-46, RM-11, MR-28, HD-14, HD-16, UR-30, EA-16.

**Tests, pure first.** A `DeliveryBound` (`admit(row, answer, ends_run) -> Deliver | Omit { first }`) has unit tests:
- `rs_34a_a_row_delivers_its_first_n_and_omits_the_rest`
- `rs_34a_rows_keep_their_own_budgets` (two sources of one kind)
- `rs_34a_a_rare_kind_after_a_flood_is_delivered`
- `rs_34b_an_answer_is_delivered_once_per_action_and_kind`
- `rs_34b_an_answer_naming_an_unissued_id_is_bounded`
- `rs_34b_the_event_that_ends_the_run_is_delivered_past_the_bound` (the fallback row: N `info`, then a `fatal`)
- `rs_34b_the_first_omission_of_a_row_is_announced_once`

Then Runs:
- `rs_35_count_equals_delivered_plus_dropped_plus_omitted_per_row`: ring depth 8, N = 3, the `EVENTS_DROPPED` row included.
- `kc_31_an_omitted_event_still_reacts`: an omitted `stop` after the end lands in `also`; an omitted mark leaves no mark.
- `kc_42_an_artifact_that_meets_an_omitted_window_lists_the_kind`: one inside, one outside, one with no map.
- `kc_29a_an_omitted_event_takes_no_index`: `events(0)` equals the Manifest's.
- `kc_29b_wait_for_sees_the_notice_not_the_omitted_event`.
- `sb_26_a_bad_ezsdr_events_is_refused`: 0, −1, 100 001, 1.5, `"1000"`, `[1000]`, `true`; a missing key means 1 000.
- `kc_45_the_bound_in_effect_is_recorded_without_a_section`.
- `ea_11_a_refusal_past_the_bound_is_in_the_reply` and `ea_13_a_capture_past_the_bound_is_readable` (N = 1).
- A device-paced test: the data thread and the control thread share one budget. G09 stays a known survivor (`plan/maintenance/tools/known-survivors.txt:3`).

**Mutation rows.**
- *New*, each one change:
  - `< n` becomes `<= n`;
  - the answer check is dropped;
  - answers are spared on every call, not once per (Action, kind);
  - the issued-id check is dropped;
  - the end-cause force is dropped;
  - every omission is announced;
  - an omitted event marks;
  - an omitted event skips its reaction;
  - the key is the kind, not the row;
  - `omitted` is left out of the snapshot;
  - the per-row `dropped` is removed;
  - the default becomes 999;
  - the range becomes `0..` or `..=100_001`;
  - the window's comparison is off by one.
- *Re-anchored and checked killed:* phase6 F01, F02, F03, F05 (`events`, `wait_for`); phase7 G09, D01, D02 (ring-full), D03; maintenance J74, J75, J92, J249.

**Hardware and bench audit** (§9 step 1). These count delivered bodies:
- `crates/ezsdr-radio-uhd/tests/common/measurement/h4.rs:312,327`
- `multichannel.rs:854-860,977`
- `measurement.rs:3523`
- `common/mod.rs:612` (the `events` helper)
- `s4bench.rs:135-137`, through observations

Following #106's OQ-6 (`n106-decisions.md:15`), the helper fails on a kind whose row has `omitted > 0` unless the test opts out. The bench profiles set `delivered_per_source_kind` to 100 000. Each `#[ignore]` probe gets a FakeDevice rehearsal past N.

**Risk.** Risky: KC-29a's identity, and state that two drainers share under one lock. Steps 2 and 3 apply.

## 10. Not checked

No build, so the sizes are layout arithmetic. Not checked either: whether a UHD close or restart failure without an Action really recurs per resume (§2); whether `START_LEAD_SHORT` fires on a restart (it stays bounded either way); the cost of converting the window under the lock (KC-42 already converts under one); the Python 3.9 container.
