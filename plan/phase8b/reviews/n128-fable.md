# #128 — design review of the chosen direction (AGENTS §9 step 0)

Reviewer: claude-fable-5-2, 2026-11-30, `main` 2a1e3d78, read-only. No build and no test was run.
VERIFIED = read in the tree at the cited line. INFERRED = reasoning from that reading, not executed.

Process note: I opened the draft before I had written my scenarios down (the brief asked for the other order).
The scenarios in §1 come from the goal and the code only; they were not checked against the draft's list first.

## 0. Verdict

The direction holds: first N per counter row, exact counts, positions unchanged, reactions for every drained
event, one notice per row. I found no index that names two events, no hang in a Python call, and no Policy
that fails to stop or abort, provided the rules of §3 below are written as stated there.

Two things are wrong as decided, and both are user-visible or defeat the goal:

- **F1 (major):** the answer exemption is keyed on "an id the Run issued". Modules also issue ids, without
  limit and outside the action log, so the exemption lets the list grow with a fault's duration.
- **F2 (major, owner):** OQ1 bounds the `TIME_ERROR` that EA-16 promises for a late `switch`. That event
  shares its row with the per-drop flood, so the promise fails exactly in the long Runs the bound is for.

The other findings are minor or notes. §5 lists what the draft's §6 table lacks or, after OQ3, no longer needs.

## 1. My failure scenarios for a per-row delivery bound

| # | Scenario | Result against the chosen direction |
|---|---|---|
| S1 | An index moves or is reused when a body is not kept. | Holds: the list is append-only and the decision is made under the `delivered` lock (`stepping.rs:216-232`). |
| S2 | A consumer that finds its event by Action id waits forever or misses a refusal. | Holds for Session Actions (`session.py:444-457`, `lib.rs:481-489`). See F1 for the rule's scope. |
| S3 | An event that would stop the Run is past N and is skipped. | Holds: reactions do not depend on delivery. Three cases are undefined: F5. |
| S4 | The exemption itself grows without bound. | **Fails: F1.** |
| S5 | A rare event shares a budget with a flood and is hidden. | Fails on shared rows: F2, F4. |
| S6 | The Manifest's per-row sum does not add up. | Fails by construction in two races: F3. |
| S7 | Two drainers decide on one budget at once. | Holds if the budget, the answered set and the notice flag live under the `delivered` lock. F1's fix adds one lock order (stated there). |
| S8 | Memory still grows between drains. | Holds: every drainer is periodic while Modules emit. Not affected by the bound. |
| S9 | A wait loop reads "no event" as "the fault stopped". | Accepted by OQ2 with the notice. See F6 for the one case the notice does not name. |
| S10 | A test or bench probe that counts bodies changes silently. | Draft §9 audits the UHD probes only: note N3. |

## 2. Findings

### F1 (major) — Module-submitted Actions make the exemption unbounded

Evidence (VERIFIED):
- A Module's submission takes its id from the Run's counter: `coordinator/pipeline.rs:1246`, and `:1240` for `Abort`.
- The native Executor submits every Action its components produce: `crates/ezsdr-exec-native/src/lib.rs:216`.
- Those Actions are in no log: "the log records Session Actions only" (`design/04-run-and-session.md:174`).
- A Provider answers by the dispatched id whatever its origin: UHD `control.rs:272-408`, Mock `lib.rs:903-909`.
- The draft's rule spares the first answer per (Action, kind) for any `id < next_action` (draft §4.2), and its
  cost claim is "answers grow with the Actions, as the action log does" (draft §2). The second half is false
  for Module ids.

Sequence (INFERRED; the pieces above are VERIFIED):
```
a responder component submits one TxBurst per received frame      # exec-native lib.rs:216
the Provider refuses each (stream stopped, overlap, late)        # COMMAND_REJECTED { action: Some(id) }
each refusal is the first answer to a fresh issued id            # exempt, never counted against N
```
Observable: `events.delivered` and the answered set grow by one entry per frame for as long as the fault
lasts. The row's `omitted` stays 0 and no `EVENTS_OMITTED` appears. This is the issue's own sequence, moved
from "a Module that warns per block" to "a Module whose Actions are refused per block". Phase 10's Reactor
engines make it the ordinary case, and it would be frozen at v4.0.

Fix (removes a rule, adds none): an answer is spared only when it names an Action the **Session or the
schedule** dispatched. Every consumer that matches by id matches only those: `refused()` at `lib.rs:481-489`
and `Rx.result` at `session.py:453`. The Kernel records the answerable ids at dispatch (`Origin::Session`,
`Origin::Schedule`; `state.rs:117-121`), which replaces the `id < next_action` test. Memory then grows with
the action log and the agenda, as draft §2 claims. An answer to a Module's Action is bounded like any event.
- Lock order this adds: admission → the lock holding the set. `drain_and_react` takes no admission lock
  (`stepping.rs:206-241`), so I see no inversion. INFERRED.
- KL-48's sentence becomes "an answer to an Action the Session or the Spec's schedule submitted".
- **What the fix costs.** A capture a component requests has a Module id, so its `CAPTURE_WRITTEN` is bounded
  on its row. Past N the server's `scan()` (`ezsdr-server/src/lib.rs:390-403`) never learns the URI and
  `read` refuses it (EA-13), while the artifact is still in the Manifest's `artifacts`. No Session runs a
  component today (KL-24, `KNOWN_LIMITATIONS.md:301`), so nothing breaks now. INFERRED. I would not split
  refusals from successes to avoid this: that is a second rule. Phase 10 can give `read` the artifact list.

### F2 (major, owner re-decide) — the late switch's `TIME_ERROR` is promised and is now cut

Evidence (VERIFIED):
- EA-16 promises it: "a `radio.TIME_ERROR { send_asap }` for the switch tells how late it was"
  (`design/16-easy-api.md:102`); the docstring repeats it (`python/ezsdr/session.py:508`).
- The switch's event and the per-drop events use one row, the tx stream node and `TIME_ERROR`:
  `radio-uhd/src/provider/control.rs:472` and `tx.rs:1207`.
- The payload has an `action` field for the switch (`crates/ezsdr-radio/src/lib.rs:755-757`), but every
  construction outside tests writes `action: None`: `control.rs:467`, `tx.rs:1206`, Mock `lib.rs:1009` and
  `:1958` (`grep -rn "TimeErrorPayload" crates --include=*.rs`, then each site read). So no reader can pick
  the switch's event out of the row today either, and RM-22's 2026-11-07 row (`design/07-radio-model.md:514`)
  describes a field nothing sets.
- OQ1 bounds every `TIME_ERROR`, "a late switch's included" (draft §8).

Sequence (INFERRED):
```
a repeat drops and resumes for hours (KL-13)        # row (usrp/tx/s0, TIME_ERROR) reaches N
tx.switch(x) during a gap                           # admitted; the Provider moves it (UR-38)
s.wait_for(["radio.TIME_ERROR"], t)                 # None
```
Observable: the user reads "no `TIME_ERROR`" as "the switch was on time". It was late by the gap. The
`EVENTS_OMITTED` for that row was delivered hours earlier, at an index the `_waited` cursor has passed.

The same holds for the `TIME_ERROR` of a `repeat(at=…)` moved past a Stop region (`design/16-easy-api.md:105`).

Options for the owner:
- **Recommended:** a `TIME_ERROR` about one Session Action (the late switch, the moved repeat) names it and
  is an answer; F1's rule bounds it per Action. The cost is real, not one line: `control.rs:462-472` has the
  id in scope (`:408`), but `tx.rs:1200-1207` must be handed the held booking's Action. Mock emits neither
  case with an id and never pauses a repeat (KL-16), so its parity is unchanged. INFERRED.
- Keep OQ1 as decided. Then EA-16:102, EA-16:105, RM-37 and `session.py:508` must say "within KL-48", and
  KL-48 must list "how late a switch was" among what is lost. The draft's §6 has none of these rows.

Either way the never-set `action` field needs an orchestrator decision: set it or delete it.

### F3 (minor) — the per-row identity is not exact at the snapshot

Evidence (VERIFIED):
- `count` is incremented before the queue's lock is taken (`event.rs:581-582`, `:663-665`).
- Step 6 drains, releases the lock, then reads the counters (`ending.rs:436-441`).
- The Manifest clones `delivered` later, at assembly (`ending.rs:146`), and falls back to live counters
  when step 6 stored none (`:145`).
- A round's trailing drain runs with no `closing` check (`stepping.rs:183`), so a thread RS-8a gave up on
  can still append.

Sequences (INFERRED):
```
(a) emitter: count += 1 … step 6: drain, snapshot … emitter: queue body      # count > delivered + dropped + omitted
(b) step 6: snapshot … abandoned step-3 thread returns, drain_and_react      # body in delivered, not in count
```
Observable: a Manifest whose row does not satisfy OQ5's identity. Today's RS-35 identity has the same two
holes, but it is "over the whole table" and no reader checks it per row. OQ5 makes it a per-row promise.
"Read under the `delivered` lock" (draft §4.10) does not close either, because `count` is outside that lock.

Fix: increment `count` inside the ring's and the control queue's lock (both paths already take it; RS-33's
"counted before queued" still holds). At step 6, under the `delivered` lock, drain and read the counters
while holding those two locks, and seal the list so that a later drain appends nothing. Then the identity is
exact for every Run, and the test `rs_35_count_equals_…` can run with a second emitting thread.

### F4 (minor) — three shared rows hide rare events, as the rejected option (d) does

- **The fallback row** is one for the whole Run (`event.rs:551-569`). N unforeseen events of one Module's
  kind hide every later unforeseen event of every other Module, and the notice names
  `{ unforeseen, ezsdr.unforeseen }`, not the kind. VERIFIED by reading; no Module in the tree is known to
  reach the fallback row (I did not confirm this from bench Manifests).
- **`(kernel, EVENTS_DROPPED)`** is one row for every dropped kind (`event.rs:512-531`). After N drains with
  drops of kind A, the first drop of kind B is not announced live and marks nothing (its default reaction is
  `mark_artifact`, `policy.rs:68-70`).
- **`(device node, COMMAND_REJECTED)`** holds every Action-less refusal of every stream
  (`radio-uhd/src/provider/core.rs:1075-1079`): `rx.rs:343,503,606,623`, `tx.rs:1290,1311,1466`.

None needs a rule. Each needs a sentence: RS-34a says the fallback row's budget is shared and its notice
does not name the kind; KL-29(b) says a ring drop past N is told by the row's `dropped` only.

### F5 (minor) — three cases of "the event that ends the Run is delivered" are undefined

- **A dropped body.** A stopping body the ring dropped ends the Run through RS-36 with no body
  (`stepping.rs:233-239`). KL-48's "never left out: … the event that ended the Run" is false there. With
  `EVENTS_DROPPED` now bounded, `events()` may hold nothing about the end. Say "when its body was drained".
- **An escalation.** An omitted `abort` that arrives after an orderly end makes `request` return false
  (`ending.rs:216-225`). The Run aborts; the body is omitted; only `also` names the kind. Either deliver the
  event that set **or escalated** the end (at most two per Run), or say that `also` may name an omitted event.
- **The notice's own reaction.** The draft gives a default (`continue`) but not whether the notice reacts.
  A user Policy can map `ezsdr.EVENTS_OMITTED` to `stop` or `mark_artifact`. Define: the notice reacts like
  a delivered event, before the body it stands for, and is the cause if it ends the Run. This also gives
  OQ3's "light" choice a use: a user who wants a mark at the cut sets `mark_artifact` on the notice.

The rule is otherwise well-defined. `request` returns true to exactly one caller under the `end` lock
(`ending.rs:210-215`), inside the `delivered` lock, so concurrent drains agree. VERIFIED.

### F6 (minor) — the key of "first per (Action, kind)" must be the table's kind, and `emit_answer` control-path only

- `emit_control` keeps the event's own kind string and never checks it against the table
  (`event.rs:660-667`). Keyed by string, one Action can be answered under unlimited kinds. Key by the
  resolved kind index (an unknown kind is `ezsdr.unforeseen`), or by the counter row.
- State that `emit_answer` has no hot-path form. An answer is then never ring-dropped, which is what makes
  "first" well-defined under RS-34. All three converted sites are control-path today
  (`sink-capture/src/lib.rs:175,381`, `core.rs:1078`). VERIFIED.
- The key ignores the source. A second instance that answers the same id under the same kind first takes the
  slot. With F1's fix this needs a Module that names another instance's Session Action; I rate it a note.

### Notes

- **N1.** `delivered_per_source_kind` = 100 000 with 37 rows allows about 13.7 GB by the draft's own sizes
  (draft §2). The range is the owner's (OQ4); KL-48 should give the memory per row.
- **N2.** KC-46's wake counts appended events. Reactions of omitted events still reach `stop_early` through
  `reacted` (`paced.rs:115-116`), so nothing is lost. VERIFIED.
- **N3.** The audit of draft §9 names UHD probes only. The same check ("fail when a counted kind has
  `omitted > 0`") belongs in the Kernel, Mock and acceptance test helpers that count delivered bodies. Not searched.
- **N4.** `count()` clones the list on every reply (`ezsdr-server/src/lib.rs:445-449`). With answers exempt
  it grows with the Actions again; a length accessor is one line and belongs in this step.

## 3. Answers to the brief's five points

1. **Wrong observable results.** F1 (growth), F2 (a missed event the API promises), F3 (identity). No hang:
   `Rx.result` waits only on answers to its own Session ids (`session.py:444-457`). No missed refusal:
   `submit`'s `refused` reads only refusals naming dispatched ids (`lib.rs:481-489`); a start's device
   refusal carries its id too (`rx.rs:530`). No index names two events. The shared budget is safe under
   the `delivered` lock.
2. **`emit_answer`.** Sound as a mechanism, not minimal in scope: F1. No other consumer matches by Action id
   outside tests. Searched: `grep -rn "CommandRejectedPayload\|CaptureWrittenPayload\|RequestRejectedPayload\|TimeErrorPayload" crates/*/src python/ezsdr plan/maintenance/tools bench`.
   The only readers are `ezsdr-server/src/lib.rs:399,486`; `session.py:453` reads the field directly. The Module always knows it is answering:
   every converted site holds the dispatched id.
3. **Well-defined?** Yes with F5's three sentences and F6's key.
4. **Simpler?** F1's fix replaces the issued-id rule with the dispatch record. Nothing else I tried removes
   a Kernel name: a per-kind flag cannot split `COMMAND_REJECTED` (the draft's (h) is right), and "every
   stopping event is delivered" would need the cleanup to bound it.
5. **§6 table:** below.

## 4. Points the owner must re-decide

- **OQ1, scope of an answer (F1):** only Actions the Session or the schedule submitted. This changes KL-48's wording.
- **OQ1, scope (F1), its cost:** a component-requested capture past N is not readable through `read`. No Session has components today.
- **OQ1, the late switch's `TIME_ERROR` (F2):** an answer (recommended, a real change in the UHD Module), or amend EA-16 and KL-48.

The rest is the orchestrator's: F3–F6 and the notes.

## 5. The draft's §6 table

Remove (OQ3 dropped `marks_omitted`):
- the `ArtifactRef` and `marks_omitted` parts of the RS-27/28, RS-30 and KC-42/45 rows;
- the schema list: only `schemas/manifest.v1.json` and `schemas/server/reply_frame.v1.json` embed
  `CounterRow` (`grep -l 'CounterRow\|"counters"' schemas`). `artifact_ref`, `action`, `action_template`,
  `dispatched`, `experiment_spec` and `sink/capture_written_payload` do not change;
- principle 4's "and on the artifact" (draft §5), and the `kc_42_…` test and the window mutation row (draft §9).

Add:

| Where | Today | Amend |
|---|---|---|
| EA-16 (`design/16-easy-api.md:102`, `:105`); `python/ezsdr/session.py:508`; RM-37 | a late switch, and a repeat moved past a Stop region, are told by `TIME_ERROR` | per F2's decision; RM-22's `action` field (`design/07-radio-model.md:514`) is set or removed |
| RS-16 (`design/04-run-and-session.md:174`) | a Module's Action has an id and no log entry | RS-34b cites it: such an id is not answerable (F1) |
| KC-32 (`design/06-kernel-coordinator.md:387`) | `also` names later Policy requests | the named event may be omitted (F5) |
| KC-29 (`design/06-kernel-coordinator.md:366`) | "`events()` already shows what ended the Run" | when its body was drained (F5) |
| RS-33 (`design/04-run-and-session.md:218`) | counted before queued | counted under the queue's lock, if F3's fix is taken |
| KL-5's workaround (`KNOWN_LIMITATIONS.md:48`) | "watch for `TX_UNDERFLOW`" | within KL-48 |
| KL-23's workaround (`KNOWN_LIMITATIONS.md:297`) | "watch `events()` for `radio.COMMAND_REJECTED`" | holds for a `start()`'s refusal (an answer, `rx.rs:530`); an Action-less one is within KL-48 |
| RS-28 or KC-31 | — | the notice's reaction and its order against the body (F5) |

I checked the KC-29a/b, KC-31, KC-46 and RS-33…36 rows against the spec text and found them right. The other rows I did not re-derive.

## 6. Not checked

No build or test. Whether any Module reaches the fallback row in practice. Whether an Action-less UHD
refusal recurs per resume (the draft's own INFERRED). The tests of N3. The Python 3.9 container.
