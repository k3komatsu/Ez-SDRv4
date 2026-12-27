# A refused setting leaves the configuration (A11): design

| Field | Value |
|---|---|
| Status | implemented 2026-12-28 (deviations in §2); design accepted by the owner 2026-12-27; revised the same day after the reviews by Astra and Neon (both FAIL on details, both keep the direction; §11). The design itself was read at `867fb120`, nothing built or run then. Reviews of the code: [refused-setting-dispositions.md](reviews/refused-setting-dispositions.md) |
| Test plan | [40b-refused-setting-tests.md](40b-refused-setting-tests.md); its test names (C1, K1, …) are used here |
| Findings | A11 in [prefreeze-findings.md](reviews/prefreeze-findings.md) (KA K07, SA SIM-11, DF DP-9, X-03, RA), KL-23 |
| Mechanism | `mech:planned-state-read-as-actual`: the Kernel keeps a value that was only planned |
| When | before the v4.0 freeze (§8); a risky step (Action identity, queue, a lock) |

V = VERIFIED, read in code. I = INFERRED. Paths: `K/` = `crates/ezsdr-kernel/src/`, `M` = `crates/ezsdr-mock-radio/src/lib.rs`, `U/` = `crates/ezsdr-radio-uhd/src/provider/`, `R/` = `crates/ezsdr-radio/src/`, `S` = `crates/ezsdr-sink-capture/src/lib.rs`, `P` = `python/ezsdr/session.py`.

## 1. Decision

**When a Module refuses an update at receipt, the value leaves the Kernel's configuration at once and the key shows the value before it.** The Module says so with one new call, `EventSink::emit_refusal(action, event)`, which restores the value and delivers the event.

```python
sdr.rx.start()                    # receiving at 2.0 GHz
ch = sdr.rx_channels[0]
try:
    ch.frequency = 2.45e9         # refused: the stream is running
except ezsdr.Rejected:
    pass
print(ch.frequency)               # today 2.45e9; after this step 2.0e9
```

**The owner's answer (2026-12-27):** design A accepted. `sdr.rx.frequency = x` (D7) is a separate question and not part of this step.

Decided by the orchestrator on Fable's check (F1 to F3):

- A refusal after the Module has finished with the Action may use the same call. In v4.0 it is delivered as an event and has no effect on the configuration. This is a Ceiling, not the rule.
- Every drain path of a radio that drops an update without applying it calls `emit_refusal`.
- The value is restored only when the Action was dispatched to the instance that emits the refusal.

Decided by the orchestrator on the two reviews:

- A fold covers one instance and reads its finished count once (§3.1).
- A prepared Sink reports a refusal also when its clock cannot be read (§4).
- MA-14 speaks of a refusal at receipt; an Action that fails the whole step is that step's failure (§6).
- UHD accepts no setting after the loss is published (§4).
- A drain's refusal may come before `DEVICE_LOST` (§10).

Reasons:

1. **The getter is wrong today.** Dispatch writes the value (`K/coordinator/admission.rs:319-321`) and nothing removes it. Both radios refuse it in the shared `Staging::set` (`R/staging.rs:2518`) and keep the old one (V). `python/examples/cfo_estimate.py:43` computes its answer from two getters.
2. **Later checks are wrong too.** `coerce` offers the whole configuration, so a component's refused gain makes a valid frequency fail with a reason that names the gain (KL-23, V).
3. **After the freeze it is a Kernel major** (§8). RF safety is no reason for urgency: today's envelope judges each key alone (RM-33).

## 2. What the user sees

| # | Case | After this step |
|---|---|---|
| 1 | refused at admission (range, envelope) | as today: the old value |
| 2 | refused at receipt: receive stream streaming, transmit stream busy | **the old value** |
| 3 | case 2 through `sdr.submit(...)` | **the old value**; no `Rejected`, as today (D3 to D6) |
| 4 | coerced to the grid | as today: the coerced value. If the radio then refuses it, the old value; the log entry keeps the coercion |
| 5 | a radio value with an instant, from a Session or a `schedule` | **the old value**: every radio refuses an instant (`R/staging.rs:2522`) |
| 6 | a component's value the radio refuses | **the old value**. The Run's event bound may cut the event, since a Module's id is not answerable (RS-34b); the notice row counts it, the value is restored all the same |
| 7 | accepted, then the device fails to apply it at a start or a burst | as today: the value just set, which the next start tries again. The failure is an event |
| 8 | accepted while a finite segment still runs | as today: the new value, which the next start uses |
| 9 | a capture request's own keys at the Sink | refused at receipt: the previous request's. Refused later (a `Stop`, `sink.cancel`, a start time that cannot be converted): its own. `sdr.set` on an output raises nothing for either, since the server returns only `radio.COMMAND_REJECTED` with the reply. Not part of the getter's promise |

**The getter's promise for radio keys:** after the radio has handled an update, the getter shows the staged value: what a newly booked start or burst will use. It does not change a start or burst already booked, which owns a copy, and it is no measurement of the device. An update still waiting for the radio may show for a moment. A key whose first value is refused has no value: the property raises `Error`, `effective` lacks the key.

**A refusal can end the Run.** If a Policy stops on `radio.COMMAND_REJECTED`, or the device is lost at the same time, the server answers `ended` before it looks at refusals (`crates/ezsdr-server/src/lib.rs:721-732`), so the setter and `submit` raise `RunEnded`, not `Rejected`. As today; the docstrings now say it.

**The log keeps the attempt.** The entry stays `admitted`, with the value asked for, its coercions and its ActionId: the Kernel did admit it. `Rejected.entry` can therefore show an admitted value that `effective` does not have. The event with that id says what happened.

**A refused `start` or `repeat` changes no value (D20, 2026-12-28).** `start(frequency={0: a, 1: b})` sends one value after another. Python cannot know the radio's ranges, so it does not check all first: when a value or the start is refused, it sets back the values already taken, in reverse order, then raises the refusal. The log shows both sets. A refusal that ends the Run raises `RunEnded` and nothing is set back.

**As built (2026-12-28).** The capture Sink is unchanged: its refusals keep `emit_answer`, because a capture stops being a parameter change (B11). S1, S2, the mutation rows A11-13 and A11-21 and the HD-14 text are not done; KC-27's Ceiling says so.

## 3. Mechanism

### 3.1 Data

A new private type in `K/coordinator/configuration.rs`, with no lock and no call out of it:

```rust
struct Configuration {
    settled: BTreeMap<Ident, BTreeMap<Key, Value>>,   // prepare's values and every update finished and not refused
    pending: Vec<Pending>,                             // in dispatch order
}
struct Pending { id: ActionId, inst: Inst, nth: u64, fragment: Ident, key: Key, value: Value }
```

- `shown()`: `settled` overlaid with `pending` in order, so the newest one left wins. This is what `effective()`, `coerce` and the checks read.
- `fold(inst, finished)`: reads `finished()` **once**, then moves that instance's entries with `nth` up to that count into `settled`, in order. `nth` is what `Queue::push` returned; `finished` is the queue's own count (MA-14b, `K/coordinator/state.rs:84-98`).
- `dispatched(..)`: folds the target instance, then appends.
- `refuse(id, inst)`: **folds the emitter's instance first**, then removes the entry with that `id` if its `inst` is the emitter's. Anything else changes nothing: an unknown id, another instance's Action, an Action that is no update, an update already folded.

**Invariant:** what is folded of an instance is a prefix of what was dispatched to it, less what was refused. The queue is FIFO and a fragment has one instance, so no newer value of a key is ever folded under an older pending one. One read per fold is what keeps this: `recv()` takes only the queue's own lock, so the count can move during a fold. Read again for each entry, it could leave A pending (count 0) and fold B (count 2), and the getter would show A over the newer B (C3).

Fold must come before the removal. Without it a late refusal would restore the value or not, depending on whether another dispatch had happened in between.

No report of acceptance is needed: finished and not refused means taken. That is why the drain paths of §4 must speak.

What a Module does with its queue decides the rest:

- It calls `recv()` again without refusing: the value counts as taken, even if the Module broke its duty.
- It never calls `recv()` again: a device-paced Session call fails on the host budget as today (KC-21a). An update a Module sent has no such wait; it stays pending and shown. No new timeout.
- It refuses an update it has not taken yet: the entry is removed. No honest Module can do this, since it learns the id from `recv()`; C1 fixes the result all the same.

`pending` holds the Actions still queued or in hand, plus those finished since the instance's last fold; the latter show the same value either way.

### 3.2 Locks

`Shared.configuration` stays one lock of the class it has (`Which::State`), now `Arc<Locked<Configuration>>` so that the views can share it.

| Path | Order |
|---|---|
| Dispatch | admission lock → configuration → `Queue.state` (inside `push`, and to read `finished`) |
| `emit_refusal` | the caller's own locks (its slot lock when stepped; UHD holds no stream lock) → configuration → `Queue.state`; both released before the event is enqueued |
| `recv()`, `clear()`, `wait_finished_for()` | `Queue.state` alone, as today |
| Readers (`effective()`, three working copies) | configuration alone, copied out in one statement |

- **Dispatch holds the configuration lock across `push`.** A Provider's thread may take and refuse the Action the moment it is queued, and `nth` is known only from `push`. With the lock released between, the refusal would find no entry and the refused value would stay for good.
- `Queue.state` never takes the configuration lock (`Queue` holds no reference to the coordinator), and nobody holds the configuration lock while waiting for a slot or a Module. So there is no cycle. The KC-24a sweeps do not see `Queue.state`, so this half rests on reading.
- **It also rests on the queue being unbounded:** `push` never waits for room. With a bounded queue, dispatch would wait under the configuration lock for a consumer that needs that lock to refuse. The lock's comment says so.
- No supplied code runs under the configuration lock: map edits only, and no guard outlives the statement that copies the map for `coerce` and the checks. KC-24a's rule holds; its sweeps are extended (K9).
- `emit_refusal` does not take the admission lock: a Provider's `step` may run while another thread holds it.

### 3.3 The call

- `EventSink::emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError>`, required with no default, like `emit_answer`: a wrapper that forgot it would lose the restore.
- The context's sink becomes a small coordinator wrapper, `ActionView { inner: Arc<dyn EventSink>, configuration: Arc<Locked<Configuration>>, queue: Arc<Queue>, inst }`, built at `K/coordinator/pipeline.rs:655-658`. Its `emit_refusal` restores, then calls `inner.emit_refusal`; the other methods forward. It holds the two things it needs and not `Shared`, so it makes no cycle and a unit test can build it (K7). The field scan `kc_24a_every_shared_lock_is_a_recording_lock` learns `Arc<Locked<`.
- The check is per instance. An Executor that serves two Islands is one instance and may refuse for either; a comment says so.
- **What the instance check does not do:** it protects the configuration, not the event. A Module that names another's ActionId still gets its event delivered, the server still matches it by that id, and it can use up the one answer RS-34b spares. Proving an event's origin is a separate question.
- `SinkView` and `EventCollector` treat it as `emit_answer` (root check, enqueue, RS-34b's bound).
- **The restore is done before the event can be seen**, so whoever reads the event reads the restored value. It is not done when the event is drained: by then the Action may be finished.
- An event the root check refuses returns its error and the restore stands: the Module has said it does not use the value.

### 3.4 Sequences that matter

| Sequence | Result |
|---|---|
| Two updates of one key in flight, U1 refused, U2 taken | U2. While U2 is queued it is already shown |
| U1 taken, U2 refused | U1 |
| Both refused | the value before U1; no value if there was none |
| U1 refused after U2 was dispatched, U2 not yet taken | U2 stays shown; if U2 is refused as well, the value before U1 |
| A Session value while a component's U1 is in flight | judged with U1 in the map; see the Ceiling in §6, KC-27 |
| `stop()` then `start()` in one Session | the configuration outlives both. A taken value stays, a refused one is gone |
| A new Session or Run | its own `Shared`, from its own `prepare` (KC-27) |
| Child Run | its own `Shared` (`pipeline.rs:1184`), so its own configuration and ids. A refusal in it changes nothing in the parent |
| Abort or orderly end | RS-6 step 1 freezes and clears the queues. Undelivered updates stay pending and shown; their ids are in `termination.undelivered`. Nothing is admitted afterwards, and the Manifest does not record the configuration. A refusal in `stop` still restores |
| Device loss | an update judged after the loss is published is refused (§4), those never taken are as in an abort |
| An Action that fails the whole step | the step's error ends the Run (KC-30); no refusal, nothing restored |

## 4. Call sites

| Where | Change |
|---|---|
| `K/event.rs:501-520`, `1144-1163`, `1183-1201` | the trait method; `SinkView`, `EventCollector` |
| `K/coordinator/configuration.rs` (new), `state.rs:255` | the type of §3.1, the field; `Queue::finished()` |
| `K/coordinator/admission.rs:313-327` | `dispatch_with`: push and record under the configuration lock. In `testing` builds a hook between the two is told whether the lock is held (K6) |
| `K/coordinator/admission.rs:42`, `pipeline.rs:896`, `1111`, `mod.rs:696` | read `shown()`; the two working copies stay plain maps |
| `K/coordinator/pipeline.rs:655-658`, `708-709` | `ActionView`; `prepare` fills `settled` |
| Mock `M:1476` `reject_action_at` via `emit_event_for` (`M:914`) | a named refusal → `emit_refusal`. Rename the route's parameter to `refused`, so no other answer takes it by accident |
| Mock `M:1455` `refuse_actions` (called at 3847, 3898, 3907) | **drain:** the function takes the reason; an `UpdateParameter` goes through `reject_action_at` with its id. An error of the event is ignored there, so `stop` still succeeds |
| Mock `M:3908-3913`, after a failed stage (MR-44) | **drain:** calls the same function with `STAGE_FAILED` |
| UHD `U/core.rs:1290` `command_rejected` via `emit_routed` (1253) | a named refusal → `emit_refusal`; same rename |
| UHD `U/control.rs:399-404`, the loop after a loss | **drain:** an `UpdateParameter` → `command_rejected(Some(id), "update_parameter", "UR-29: the device is lost")` |
| UHD `U/control.rs:440-459`, `book` | **the crossed check:** with `streams` held and before `Staging::set`, if `streams.lost_at` is set, drop the guard, then refuse as in the row above. A `Stop` already does this check (`:480`). Without it, a loss published between the loop's check and this lock ends the streams, and the value is taken on a dead device |
| Capture Sink `S:229-245` `event_for_rejection` | → `emit_refusal`. Its early return when `time.now()` fails goes: the event is then stamped with the `until` of the `step` in hand. Its callers after receipt (`S:282` Stop, `S:321` cancel, `S:361` start time) use the same call and restore nothing. `S:577` (a capture written) stays `emit_answer`: it answers an update that was carried out. `Sink::stop` (`S:672`) clears waiting requests without an event, as today |
| Six test sinks | `ezsdr-sink-capture/tests/sink_capture.rs:209`, `ezsdr-exec-native/tests/budget.rs:179` and `:200`, `ezsdr-exec-native/tests/native_executor.rs:294`, `M:4017`, `U/test_support.rs:282` |
| Python `P:539`, `P:1362`, `P:133`, `P:258` | text (§6) |
| Comments that say the opposite | `python/tests/test_easy_api.py:239`, `1487`; `crates/ezsdr-acceptance/tests/v58.rs:876` |

At a drain, all other Actions stay as they are (a row in the Mock, nothing in UHD): only an update holds a place in the configuration. Server, protocol and schemas do not change. In UHD a refusal another thread sends later names a start or a burst, never an update, so it restores nothing.

The native Executor does not change (§6, KC-27's second Ceiling).

## 5. Rejected designs

- **B, admitted and in force kept apart.** Filled when the radio applies a value, a plain `ch.gain = 10` on a stopped stream reads back the old gain until the next start. Filled at receipt it shows exactly what A shows, but needs a report for every update instead of one for the rare refusal. A is the smaller form of the same thing.
- **C, rename `effective`.** The user types `frequency`, which would still be wrong, as would later checks.
- **C2, repair it in Python.** Misses components, schedules, `submit`, Rust clients and the checks.
- **D, refuse before admission.** Whether a stream runs depends on Actions still ahead in the queue. The refusal of an *instant* depends on the key alone and could move to `validate`; that belongs to R09 and does not replace A.
- **E, restore when the event is drained.** The Kernel would have to know which kinds are refusals, and the restore comes too late for a component's next Action.
- **"Any answer to an unfinished update removes it"**, with no new method. `S:577` answers an update it carried out.

## 6. Spec rules that change

New sentences are quoted; the rest of each rule stands. Each edited rule also gains its tests from 40b in its *Test:* line and a row in its `## Changes` table.

**KC-25** (`design/06`): "…; an admitted `UpdateParameter` also becomes the newest value of `configuration[fragment][key]`, recorded with its ActionId in the same step as the push, so that no refusal can precede its record."

**KC-27** (`design/06`), the text after "`RunHandle::effective()` returns it.":
"For each key it holds the last value dispatched that its target has not refused. When the instance an `UpdateParameter` was dispatched to refuses it with `emit_refusal` (RS-32) before it has finished with it (MA-14b), the value leaves the configuration before the refusal's event can be seen, and the key shows the newest value left, or none if it had none. A refusal by any other instance, or of an Action that is no update, changes nothing. The configuration is what the target has taken for its next use, and holds an update still in its queue as well; it is not a measurement of the device, and a value taken that fails to apply later stays."
First sentence: "changes only through KC-25" becomes "changes only through KC-25 and a refusal". The second paragraph (dispatch order, whatever `at`) stays.
*Ceiling*, replacing today's: "a refusal of an update its target has finished with is delivered as an event and has no effect on the configuration in v4.0; the capture Sink's refusals after receipt are of this kind (HD-14). A value judged while another Module's update is still in flight is judged with that update's value, so a valid value can be refused with a reason that names the other key; sent again after that update is handled, it is taken. A check that ties two keys must also be judged by the Provider at receipt. A report of the values a device applied is later work."
Second *Ceiling:* "An Island's configuration holds one value per key for all its components, so where two of them have a key in common it does not say which one the value was for. That includes an update the native Executor drops because its component was stopped (spec 14 NX-8): it is not refused, stays in the configuration, and later checks of a running component of that Island see it."
*Test:* the clause "a Provider that refuses … none named" goes.

*Why a Ceiling and not a refusal by the Executor.* Two components of one Island may share a key (`design/14`, decision N5), and the configuration is filed by fragment and key (`pipeline.rs:1402`). So an update of a *running* A already hides B's value. A refusal for a stopped A would repair one case of that and leave the other, and needs a new event kind: the Executor has only two, both about something else. The Ceiling is a sentence and a test (X4).

**KC-24a** (`design/06`): "Dispatch records an update and pushes it under the configuration's lock, and `emit_refusal` takes that lock from inside a Module's call; a queue's own mutex is the only lock taken under it, and no supplied code runs under it."

**MA-5** (`design/05`), last sentence: "An event that answers an Action the Module received is emitted with `emit_answer(action, event)`, or, when it refuses that Action, with `emit_refusal(action, event)`, …"

**MA-14** (`design/05`): "An event that refuses an Action at receipt is emitted with `emit_refusal`, and with no other call. A Provider or Sink that takes an `UpdateParameter` and does not apply it, for whatever reason (a lost device, a failed stage), refuses it so: an update neither applied nor refused is one the Kernel believes in force. An Action that fails the whole step (spec 14 NX-7) is reported by that step's error, which ends the Run (KC-30), not by a refusal." *Producer obligation.*

**MA-14b** (`design/05`): "The refusal of an `UpdateParameter` at receipt comes before the next `recv()` in a stepped instance too: `recv()` is what tells the Kernel the value was taken (KC-27)."

**MA-46** (`design/05`): "(an answer carrying the Action's id, a refusal marked as one)".

**RS-32** (`design/04`): "`emit_refusal(action, event)` is `emit_answer` for an event that refuses the Action, and also takes a refused update's value out of the configuration (KC-27)."

**RS-34b** (`design/04`): "an event given to `emit_answer(action, event)` or `emit_refusal(action, event)`".

**RM-11** (`design/07`): a `radio.COMMAND_REJECTED` that names its Action "is emitted with `emit_refusal(action, event)`". **MR-28** (`design/09`) and **UR-20** (`design/18`): the same word. **RM-22** has no route text and stays.

**RM-21** (`design/07`): "(the Kernel's configuration keeps it, KC-27)" becomes "(the Kernel's configuration returns to the value before it, KC-27)". RM-25's "the refused value stays the configuration of record" is about a start the device could not configure; it stays and is right.

**MR-18** (`design/09`): "a refused one is not used" gains "and leaves the Kernel's configuration (KC-27)". **UR-26** (`design/18`): the same clause.

**MR-20** (`design/09`): "The losing step's Actions and every later one are refused the same way, with no event, except an `UpdateParameter`, which is also refused with `radio.COMMAND_REJECTED` naming it (MA-14)". **MR-44** (`design/09`): "(each is recorded as rejected …, and an `UpdateParameter` is also refused with `radio.COMMAND_REJECTED` naming it)".

**UR-29** (`design/18`): "No setting is accepted after the loss is published. uhd-control drops an Action it takes after it, except an `UpdateParameter`, which it refuses with `UR-29: the device is lost` (MA-14); it looks again under the streams' lock before it stages a value, and emits after it has released that lock."

**HD-14** (`design/10`): `emit_answer` → `emit_refusal` for `sink.REQUEST_REJECTED`; the event's time is "the current instant in the primary root, or the step's `until` when the clock cannot be read"; "a refusal after receipt (HD-11's `Stop`, `sink.cancel`, a start time that cannot be converted) leaves the configuration as it is (KC-27)".

**EA-16** (`design/16`): "returns its effective value (KC-27: the staged value, which a newly booked start or burst uses; a refused value is not kept, and one still on its way to the radio may show)".

**KL-23**: title "The getters show what the next start uses, not what the device did". Symptom: a start or burst the device fails to configure is told by an event; the getter still shows the value asked for; the device's own read-back is only in the Manifest's `applied`. The half about a component's refused setting becomes one sentence: until the radio has refused a component's bad setting (about 1 ms on a USRP), another setting can be refused with a reason that names it; send it again. The workaround loses its last clause.

**KL-35** says the opposite in two places. "still reads the value the Kernel admitted (KC-27), which the stream does not use" becomes "keeps its previous value"; "and the attribute then reads the refused value" becomes "and the attribute keeps its previous value". Its workaround loses "not from the attribute after a refusal".

**KL-24**, smaller Ceilings, at "dropped without a count or an event (NX-8)": "; `effective` shows the dropped value, for every component of the Island that has the key".

**Python:** property doc "The value staged for the next start or burst (KC-27), not a measurement. A value the radio refuses is not kept."; `effective` "What the Kernel admitted and no Module refused at receipt (KC-27)."; `Rejected` gains "A refused setting keeps its previous value; `entry` still says admitted when it was the radio that refused. If the refusal ends the Run, `RunEnded` is raised instead."; `submit` gains the same last sentence.

**Note 38**: one line in §5 (a failed booked tune is an event and never restores), and §4(a) no longer says that the configuration keeps a refused value.

## 7. Steps

Each ends with every test and its mutation rows green, and with the spec text of what it changed. The branch lands as one commit, so `main` never shows a state between them.

1. **Kernel.** `Configuration`, `emit_refusal`, `ActionView`, the six test sinks forwarding, a refusing double. Tests C1 to C3, K1 to K11. Specs KC-24a, KC-25, KC-27, MA-46, RS-32, RS-34b: they say what the Kernel does with the call. No supplied Module makes it yet, and the commit message says so.
2. **Refusals at receipt.** Mock, UHD and Sink switch together, or the two radios would differ. Tests M1, U1, S1, S2, X1 to X4, Y1 to Y5; two old asserts turn round. Specs MA-5, MA-14 (first and last sentence), MA-14b, RM-11, RM-21, MR-18, MR-28, UR-20, UR-26, HD-14, EA-16; KL-23, KL-24, KL-35 and the Python text in the same commit, whose message says that EA-16 holds for a lost device only after step 3.
3. **Loss and failed stage.** The drain paths and UHD's crossed check. Tests M2, M3, U2, U3, P1, P2. Specs MA-14 (second sentence), MR-20, MR-44, UR-29. Apart from step 2 because it adds events to a Run that is ending.

Size: about 240 lines of production code and 600 of tests (I).

## 8. The freeze

| Closed at v4.0 | Why |
|---|---|
| What `effective` means after a refusal, and what later checks judge | KC-27 states the opposite today; changing it later admits or refuses Actions differently in accepted Runs |
| `emit_refusal` on `EventSink` | a required method cannot be added to a frozen trait; with a default, old Modules would silently not restore |
| A refusal after "finished" restores nothing | later checks would change. The call is already allowed, so no Module changes if a major lifts the Ceiling |
| A value for a later instant shows from its dispatch | KC-27, second paragraph |

Can follow: the device's own number under its own name (a new protocol version, EA-6), a list of booked values, a warning on coercion (D5).

## 9. Test plan

In [40b-refused-setting-tests.md](40b-refused-setting-tests.md): the tests by sequence, the two reference models, the mutation rows, the blind prediction.

## 10. Open points and risks

Settled: **a drain's refusal comes before `DEVICE_LOST`** in the Mock's losing step, since the Kernel emits the loss after the step has returned it. UHD has a small race of the same kind. The default reaction to `COMMAND_REJECTED` only marks the artifact, so the loss still ends the Run. A Policy that stops on `COMMAND_REJECTED` gets that as the first cause; the loss then raises the cleanup to an abort and is named in `also` (`K/coordinator/ending.rs:258-275`). That is what the Policy asked for. P1 and P2 pin both.

Open:

1. **The blind prediction** was not run before the code; it is run before landing (dispositions).
2. **MR-44's drain** (§11, Neon Q7) is kept on the orchestrator's decision that both Mock paths speak, although no Run can reach it (I). It costs one call and test M3.

**Not verified.** Nothing was compiled or run. Inferred: that the lock order passes the KC-24a sweeps; that `until` is on the primary root in every class; that the Mock takes a loss at `at_ns` 0 in the same step as the start's batch, which P1 and P2 use; that `try_lock` on a mutex the same thread holds answers "held" (K6), as the existing `is_held` readings assume; all sizes.

## 11. Findings of the two reviews

A = Astra, N = Neon. Every finding was checked in the code at `867fb120`.

| Finding | Verdict | Where |
|---|---|---|
| A M1: a fold can reverse two accepted values | accepted | §3.1, C3, A11-18 |
| A M2: the Sink refuses silently when its clock fails | accepted | §4, HD-14, S2 |
| A M3: MA-14 contradicts the native Executor | accepted; Ceiling, not a refusal | §6 (KC-27, MA-14), KL-24, X4 |
| A M4, N 1: UHD's crossed loss check | accepted | §4, UR-29, U3 |
| A M5, N 3, N 4: K6 and K7 cannot work as written | accepted. K6 as an observation of ownership; N's second thread with `try_lock` is not needed for that | §3.3, K6, K7 |
| A M6, N 7: nothing kills A11-17; Module admission has no row | accepted | K5, K10, A11-17, A11-19 |
| A M7: an old assert forbids the event; Policy untested | accepted | M2, P1, P2 |
| A minor: refusal of a queued update undefined | accepted | §3.1, C1 |
| A minor: K4 passes without the check | accepted | K4 |
| A minor: K3 observes too late | accepted | C2, K3 |
| A minor, N 6: `cancel` and start-time refusals at the Sink | accepted | §2 case 9, §4, HD-14, S1 |
| A minor: a failed root check still restores | accepted | K7 |
| A minor, N 5: X2's model too coarse; test-only device calls | accepted; no random UHD test | 40b, X1, X2 |
| A minor, N 10: silence, abort, child, restart, two keys, twice refused | accepted | K3, K11, C2 |
| A minor: rules ahead of the code between steps | accepted | §7 |
| A 4: a bounded queue would break the proof | accepted | §3.2 |
| A 7: `RunEnded`; entry stays admitted; narrower promise; foreign events | accepted | §2, §3.3, §6, Y1, Y2, Y5, K4 |
| A 8: one random configuration model, one small Mock model | accepted | 40b |
| N 2: KL-35 says the opposite | accepted | §6, step 2 |
| N 8: `Rejected`'s text too broad; `tx.repeat`; Sink `set`; coercion in the log | accepted; the claim that Python cannot reach a half-applied refusal at receipt was wrong and is gone | §2, §6 |
| N 9: note 38 §4(a) is stale | accepted | note 38 |
| N 11: `refuse_actions` returns nothing; two Islands share an instance | accepted | §4, §3.3 |
| N Q4.2: write an exception for NX-8 into MA-14 | **refused**: its reason, "dead state", does not hold. A running component of the same Island may have the key (`design/14`, N5), and its checks see the value | §6, KC-27 |
| N Q7: drop MR-44's drain | **refused**: with the shared function it is one call, and leaving it out needs an exception in MA-14. The observation that no Run reaches it is right (§10) | §4, M3 |
| N 7, second half: a Session may stand in for the update in flight | **refused in part**: it kills A11-17 and is taken for that (K5), but it does not show a judgement against an unfinished component update | K10 |
