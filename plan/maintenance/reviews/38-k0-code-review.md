# 38 K-0 の code レビュー（2026-12-24）

対象は `cee64124`．採否は 38-timed-retune.md §13.1．Opus は PASS（minor 5 件，採否の表に要点）．

## Astra（high）

**VERDICT FAIL**

The implementation appears sound on the normal execution paths. The remaining issues concern contract consistency and missing acceptance coverage.

### Major

- `design/16-easy-api.md:153`, `python/ezsdr/session.py:1442` — Both promise that `at` is when a recorder request takes effect. HD-10 serves requests in arrival order. Submit captures for ticks 200 and then 100 on the same recorder. The second waits until the first finishes, contradicting that promise and UC-2 (`design/05-module-api.md:232`). Describe `at` as a lower bound for captures and explicitly reconcile FIFO capture requests with UC-2.

- `crates/ezsdr-acceptance/tests/component_actions.rs:611` — The new acceptance test exercises `LOG_X`, declared `atomic_realtime` at line 541. It never exercises the future `block_boundary` update required by §12.8(ii). A regression applying that class according to the step's `until` instead of the sample instant would escape this test. Add a timed `LOG_Y` case with a lookup straddling the effective instant.

### Minor

- `crates/ezsdr-acceptance/tests/v58.rs:788–794` — The test immediately submits the same frequency untimed and never starts a burst. It cannot establish §12.8(iii)'s unchanged next-start value. Start a burst before the untimed control and assert that it uses the original frequency. Existing staging unit tests partially cover this.

- `python/tests/test_easy_api.py:2035` — The mocked test uses integer `domain: 3`, although the wire requires `{node, local}`. Use the existing `self.AT` shape and exercise explicit and omitted times inside `aligned()`.

- `design/06-kernel-coordinator.md:359` — KC-27 says configuration changes at admission. `coordinator/admission.rs:314` changes it at dispatch. KC-17's admitted schedule batch can terminate before dispatch. Say “when dispatched,” preserving submission order and immediate visibility thereafter.

### Verified by inspection

The clock guard correctly excludes unknown and foreign roots, including estimate-only cross-root relations, while retaining registered same-root stream and ended clocks. Native comparison handles extreme ticks, Sink conversion overflow produces a request refusal, and both radios reject timed staging. I found no new fatal path attributable solely to a valid `at`.

Serde omission preserves old documents and hashing. RS-20 retains the action, exactly four schema shapes change, mutation anchors K0-1/K0-2/J235 match their intended assertions, and Python still raises `Rejected` for returned Provider refusals.

**Limitations:** Static review only. No builds, tests, mutation executions, hardware checks, or edits.
## Neon（high）

**VERDICT: PASS**

No major findings. All six review areas hold up against [38-timed-retune.md] §12–§13:

- **Clock check & receivers ([pipeline.rs]):** Refusing `SetParameter.at` when `root_id()` differs from `primary` (or is unregistered, including declared-but-unregistered stream clocks and cross-root `ClockRelation` estimates) and admitting `primary`, stream/port clocks, estimated `SampleClock`s (TM-13d), and ended/replaced clocks under `primary` matches `NativeExecutor` (`not_after`, NX-11), `CaptureSink` (`lower_tick`, HD-10), and both radios (`at.is_some()`, RM-21). Step-3 placement before `compile` and KC-24 matches KC-28. No `at` value (negative, far future, `i64::MIN`/`i64::MAX`) can end a Session: `UpdateParameter` schedules no wake; `not_after` cross-multiplies in `i128` bounded by `2^126 < 2^127` under TM-3's `2^31` cap; `CaptureSink` turns `TimeError::Overflow` into `REQUEST_REJECTED`; both radios only test `at.is_some()`.
- **Compile, serde, replay, hashing ([session.rs], [session.rs]):** `#[serde(default, skip_serializing_if = "Option::is_none")]` accepts old JSON without `at` and `"at": null`, omits absent `at` on serialization (preserving existing `action_log` and Manifest hashes), keeps `at` on RS-20 replay, and compiles without coercion or `untimed`.
- **Schemas & specs:** Only the four intended schemas (`log_entry`, `manifest`, `server/request_frame`, `server/reply_frame`) changed shape (optional `at`, `required` unchanged); the other six changed `description` annotations only. No remaining doc/comment/schema claims `SetParameter` has no time; `RS-19`, `RS-49a`, `KC-27`, `KC-28`, `UC-3`, `UC-6`, `OV-12a`, and `EA-16` agree with the code.
- **Tests, mutations, Python:** `K0-1`, `K0-2`, and `J235` in [mutations.json] match uniquely and are killed by their named tests. `Session.set` ignores `aligned()` and raises `Rejected` on both Kernel and radio Provider refusals via `_admitted`.

### Minor findings

1. **[06-kernel-coordinator.md]:** The KC-28 refusal table names only `step 3, session_earliest` for `ezsdr.time` and omits the new step-3 `SetParameter` clock check, contradicting step 3's prose above. *Correction:* Update that row to `step 3, session_earliest / SetParameter.at` (time-resolution or off-root clock refusal).
2. **[session.py]:** `Session.set`'s docstring says it raises `Rejected` "if the Kernel rejects it", omitting that a radio Provider's refusal in the submit reply (such as RM-21 on a timed value, noted in the next sentence) also raises `Rejected`. *Correction:* Change to "if the Kernel rejects it or a radio refuses it".
3. **[v58.rs]:** `rm_21_a_session_radio_value_with_a_time_is_refused_by_the_radio` follows the refused timed `2.42e9` with an untimed `2.42e9` without checking that the refused write left the staged value unchanged (§12 item 8(iii)), and its comment calls an idle TX stream "stopped". *Correction:* Use a distinct frequency for `timed` (or check a burst/staged snapshot before `bare`) and clarify the comment.
4. **[pipeline.rs]:** `root(at.domain()).ok() != root(run.shared.primary).ok()` takes two registry reads and would equate `None == None` if `primary` were unregistered. *Correction:* Use `clocks.get(at.domain()).ok().map(|d| d.root_id()) != Some(run.shared.primary)`.

**Could not check / risk:** Read-only review — did not compile, run tests, `rules.py`, `schema_freeze`, or execute mutation rows `K0-1`/`K0-2`/`J235`; `K0-1`'s `at.and(None)` auto-deref/type-inference and `schema_freeze` byte-equality should be verified by the build and mutation gate before landing.

## Neon の再確認 1（`1e242fc5`）

**VERDICT: FAIL**

Code, test, and mutation fixes from [38-timed-retune.md] §13.1 are sound, except two untrue normative sentences introduced by the diff:

### Findings

- **Major** — [design/05-module-api.md:230] (UC-1): claims the Kernel checks "only that the class was declared (RS-17) and, for a Session's `SetParameter`, the clock of its `at` (KC-28)". That omits a Session's verb to a component (which can compile to `UpdateParameter`), contradicting KC-28 and [pipeline.rs:1057].
  *Correction:* change to "for a Session's `SetParameter` or verb to a component".

- **Major** — [design/06-kernel-coordinator.md:368] (KC-28 step 3): claims "a verb to another target is judged by its receiver". False for a `TxBurst` verb (`radio.start_repeat`) to a Provider: KC-24 step 7 ([admission.rs:146]) refuses an off-root or unregistered `at` (`SC-23b`) before dispatch.
  *Correction:* change to "a verb to another target is not checked here (KC-24 step 7 checks a `TxBurst`'s `at`; others are judged by their receiver)".

### Verified

- **Clock check ([pipeline.rs:1057-1058]):** refuses no previously working component action (`UpdateParameter` failed NX-11, `Command` NX-7, `TxBurst` SC-23; only a theoretical `CompileRule::None` verb or update to a stopped component under NX-8 with a foreign `at` changes). Single-lookup `!= Some(run.shared.primary)` is sound.
- **Tests:** in [component_actions.rs:627-633], `at = T0 + 15_000_001` straddles `[T0+14ms, T0+16ms]` (`pair[0].1 < at < pair[1].1`), so `assert_eq!(y, ...)` fails if `block_boundary` applies at `until`. [coordinator.rs:1719-1730] and [test_easy_api.py:2035-2040] fail for the right reasons.
- **Mutation `K0-2` ([mutations.json:64236-64244]):** matches [pipeline.rs:1058] uniquely and is killed by `kc_28_a_set_parameter_s_time_must_be_on_a_clock_of_the_run`.
- **Other specs:** UC-2 (matches HD-10), KC-27 (matches KC-17, KC-25, [admission.rs:314]), EA-16, [session.py:1441-1445], and KL-35 match the code.

**Skipped / risk:** Read-only review (no builds, tests, `rules.py`, or mutations run), and Opus's verbatim review was absent (checked against §13.1's summary); run the full gate after fixing UC-1 and KC-28.
