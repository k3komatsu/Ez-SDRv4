# 38 K-0 の設計レビュー（2026-12-24）

対象は 38-timed-retune.md の v2（`f65a587c`）．採否は同文書 §13．Fable の報告は採否の表に要点だけを写した．

## Astra（high，2 つ目のアカウント）

**VERDICT FAIL**

Keep K-0. I found no additional Kernel type or schema change necessary for A or for B with numbered RX keys, provided the following restrictions are accepted. The note overstates what admission guarantees.

Paths below use the abbreviations in `38-timed-retune.md:8`.

### Major

1. **A does not prevent partial changes.** `38-timed-retune.md:75–79,126,169`, `crates/ezsdr-exec-native/src/lib.rs:344–358`, `python/ezsdr/session.py:670–682`. A component emits c0, c1, burst. Admission rejects c1, the Executor continues, and the Provider receives c0 and the burst. Its refusal latch never sees c1. Python likewise retains earlier successful writes. Require an explicit complete set of values for a grouped hop at booking, or disclaim atomicity and refuse configurations requiring it.

2. **The TX safety proof assumes hardware equality.** `38-timed-retune.md:84–86`, `design/18-uhd-radio.md:345`, `crates/ezsdr-radio-uhd/src/provider/core.rs:1445–1473`. Frequency and gain read-back differences are recorded but accepted. A target on a band edge can therefore transmit outside the checked envelope. Require a conservative bound covering hardware quantisation and settling, or refuse the hop. Recheck gaps after a late burst moves (`design/07-radio-model.md:180`), including its physical end.

3. **K-4 cannot use the existing late event for refusal.** `38-timed-retune.md:197`, `crates/ezsdr-radio/src/lib.rs:864–870`, `design/05-module-api.md:173`. `LATE_COMMAND` requires an actual applied instant and lacks an Action ID. A refused hop has no applied instant. Permit the Vocabulary’s identified refusal event instead. Use `COMMAND_REJECTED` with the lateness reason. Preserve the existing late-application rule for vocabularies that choose it.

4. **K-2 is too broad.** `38-timed-retune.md:192`, `plan/phase1/00-overview.md:154`. OV-12a explicitly protects NX-13, an Executor refusal guarding the Manifest’s determinism claim. The proposed exception would appear to release it. Exempt only refusals owned exclusively by Vocabulary or Module contracts, preserving every Kernel-imposed producer obligation.

5. **K-1 leaves conflicting promises.** `38-timed-retune.md:191`, `design/04-run-and-session.md:270`, `design/05-module-api.md:232–234`. RS-49a still promises application at the scheduled instant. A staged value can instead be superseded before any start. Define Vocabulary-declared staging, replacement and refusal even while idle, retain UC-2 ordering, and qualify RS-49a by the update class.

### Minor

6. **K-0 needs stronger boundary tests.** `38-timed-retune.md:258–263`, `design/14-native-executor.md:117`, `crates/ezsdr-sink-capture/src/lib.rs:250–260,360`. Both capture keys already accept timed requests. An unrelated clock can produce a later Sink refusal, whereas a component fails its step. Past component updates preserve prior lookups. Test these outcomes, a straddling block, omitted versus explicit time, value coercion, and KC-27 retaining a refused value. Both radios correctly reject timed writes (`staging.rs:2513`).

7. **Missing documentation and compatibility cases.** `event.rs:1341,1495`, `session.rs:338–347`, `python/tests/test_easy_api.py:2031`, `manifest.rs:438–440`. Correct both Rust descriptions and regenerate `action` and `dispatched` annotations too. Omit absent `at` on serialization to preserve existing log bodies and Manifest hashes.

### Remaining freeze boundary

`admission.rs:196–210,314–316`, `pipeline.rs:1367–1372` confirm that checks cannot see effective-time ordering or stream paths. Section 9 should explicitly exclude retrospective configuration queries and arbitrary interleaved joint RF constraints. Numbered keys and Provider-owned records suffice for restricted A/B.

Device-paced completion means booking (`design/05-module-api.md:177`). Children have separate Runs and device-paced children remain refused (`pipeline.rs:1165,1208`). Clock IDs are Run-local.

**Unchecked:** hardware timing, settling, cancellation and throughput. UHD source was accessible. Its `fpga/usrp3/lib/rfnoc/axi_tag_time.v:207–211` confirms DDC timed commands depend on timestamped data advancing. Refuse unsupported idle-gap operation pending measurement. No execution or edits performed.
## Neon（high）

**VERDICT: FAIL** (small pre-freeze fixes needed in §12, K-1, K-4, and §9).

### Major findings

1. **Unrelated `SetParameter.at` kills a Session targeting a component.** [38-timed-retune.md] claims unrelated clocks follow each target’s existing refusal rules (NX-11 / RM-21 / HD-10). Unlike RM-21 (`COMMAND_REJECTED`) and HD-10 (`REQUEST_REJECTED`), [ezsdr-exec-native/src/lib.rs] returns `Err(ModuleError)` on an unorderable/unknown domain, which [stepping.rs] and [paced.rs] turn into `Termination::Failed { stage: Run }` (`Abort`). Before K-0, a Session could never pass an arbitrary `TimePoint` to a component.
   - **Correction:** In Kernel admission ([admission.rs]) or `submit`, reject `SetParameter.at` whose domain is unregistered or unrelated to `shared.primary` as a `Rejected` `LogEntry` (matching KC-29’s root rule), keeping the Session alive.

2. **K-0 misses two committed schemas and three code comments asserting `SetParameter` has no time.** [38-timed-retune.md] lists four schemas and `RS-13a/14/19`, `EA-16`, but [event.rs] (which generates [action.v1.json] and [dispatched.v1.json]), [event.rs], and [session.rs] still state `set_parameter` carries no time.
   - **Correction:** Update those doc comments and regenerate `action.v1.json` and `dispatched.v1.json` in K-0.

3. **K-1 (`UC-3`) is too narrow for both current RM-21 and Design A.** [38-timed-retune.md] (amending [05-module-api.md]) only permits refusing *"while the function runs"* or keeping for *"the function’s next start"*. Today [staging.rs] refuses timed `cold` updates even on a stopped stream, and TX streams never restart their clock ([07-radio-model.md])—values apply at the next burst. K-1 does not weaken any other Module (`exec.native` refuses `cold`, `sink` uses `block_boundary`).
   - **Correction:** Broaden K-1 to *"refuse the change when its preconditions are not met (e.g. while running or on an unsupported instant), or stage it for the next start or burst…"* and mirror in [module_api.rs].

4. **K-4 (`UC-6`) points late refusals at the wrong event schema.** [38-timed-retune.md] adds *"or refuses it and emits that event"* to [05-module-api.md]. [late_command_payload.v1.json] requires `applied: TimePoint` and has no `action` or refusal flag, and [ezsdr-server/src/lib.rs] only reports `radio.COMMAND_REJECTED` in `Submitted.refused`.
   - **Correction:** Change K-4 to *"or refuses it and emits its Vocabulary’s late-command or refusal event"*.

### Minor findings

5. **§8/§11 misstate v4.0 K-0 usability on Sinks.** [38-timed-retune.md] and [L245] say K-0 works only on custom components in v4.0. In fact [ezsdr-sink-capture/src/lib.rs] already executes timed `UpdateParameter` on `sink.capture_samples` / `sink.capture_in_memory_samples` (and `at=None` starts on the next buffered block without `RS-19` coercion, unlike `sink.capture(at=None)` which skips to `now`). Existing radios ([control.rs], [mock-radio/src/lib.rs]) properly refuse timed `SetParameter` via RM-21.
   - **Correction:** Fix §8/§11 prose and note the Sink `at=None` vs verb difference in RS-19.

6. **Unnecessary `session_earliest` call on `SetParameter`.** [pipeline.rs] and [L1252] compute `now + lead` for `SetParameter` even though `compile` ignores `earliest`; lead overflow would spuriously reject a timed/untimed `SetParameter`.
   - **Correction:** Exclude `SetParameter` in `session_earliest` (return `Ok(now)`).

7. **K-2 (`OV-12a`) is true and safe** ([plan/phase1/00-overview.md]): Vocabulary/Module refusals belong to their crate’s version provided Kernel schemas/contracts stay intact. Device-paced `wait_finished` ([paced.rs]) waits only for `recv()`/booking, not for `at`; child Runs (`KC-37a`) are unaffected.

### Missed scenarios & freeze limits (Q1 / §9)

With K-0, both Design A and per-channel Design B (`radio.rx.c<n>.retune_frequency_hz`) can be added post-freeze without Kernel changes, **but §9 omits three real freeze-time ceilings** (acceptable if acknowledged):
- **Zero-gap DDC-only Design B has no stream marker:** [ddc_block_control.cpp] retunes in one FPGA tick (0 lost samples); [continuity.rs] rejects `OMITTED` with zero jump (`GapFlagWithoutJump`), [block.rs] has no parameter-epoch field, and `GapCause` is frozen. Live components/SigMF files cannot see zero-gap hops without artificially dropping ≥1 sample.
- **No atomic multi-key update + KC-27 dispatch-time overwrite:** [admission.rs] and [L314-L316] overwrite `configuration[fragment][key]` immediately on dispatch. In Design B (no `start_rx` commit point), hopping shared-LO `c0`+`c1` takes two actions (partial failure leaves `c0` committed), and future or Provider-rejected timed updates immediately skew `coerce` and joint `(freq, gain)` checks for any earlier/untimed update.
- **Multi-rate Spec schedules for Sinks/Components:** `SpecTime.clock` ([spec.rs]) names only a resource `Ident`; on a multi-rate radio, scheduled Sink/Component actions timed on that resource fail `arm` as `ambiguous` ([pipeline.rs]).

**Skipped / risk:** Did not build, run tests, or inspect N320/X420/X310 RFNoC FPGA FIFO depth limits or `38-preowner-check.md`; the main pre-freeze risk is shipping K-0 without admission-checking `SetParameter.at`’s clock domain, which lets a single mistyped `TimePoint` abort a live Session with components.
