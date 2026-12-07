# Phase 10 stage B — test plan, Revision 2 (after Sol's review)

Worktree `~/local_work/Ez-SDRv4-p10`, base `b5cb661b`. No code and no tests are written in this run. Every `path:line` was read in this run (revision 2 re-read the code each finding points at). INFERRED marks what only the implementation or the bench can settle. The brief and the orchestrator's dispositions (`orchestrator-notes.md`) are binding and not reopened.

## Where each of Sol's findings is closed

| Finding | Closed in | Note |
|---|---|---|
| M1 B7 unreachable | §3 B7, §3a (seam), §7-1 | in-kernel Session fixture; the fixture is a `testing`-feature seam, not `#[cfg(test)]`: see §7-1 |
| M2 B1 ends `Stopped{client}` | §3 B1 | scheduled Run `Stop` after PONG and capture |
| M3 lead boundary | §3 B1, B1c, B10, B10-P | Provider-receipt boundary named, rehearsed at the Provider with controlled device time; the 5 ms citation dropped |
| M4 B8 race and threads | §3 B8, B8b, §3a | probe at the cleanup's step-3 entry; thread ids; detached lease while gated |
| M5 B3 stamp | §0-2, §1, §3 B3, B3m | confirmed: a device-paced `step` gets a device-time `until` in the primary root |
| M6 B6 counts | §3 B6 (three levels) | exact scripted overruns; the bound tested where it is visible |
| minor: PB05 / B2 | §3 B2, §5 | seeded clock; read counts; budgeted-vs-unbudgeted baseline |
| minor: B9 membership | §3 B9, §1 | refusal; cost of the view's set estimated, small |
| minor: lock probe, cleanup tail | §3 B8c, B3t | Authority wrapper records `lock_record::held()`; tail step measured, pinned |
| note: `action.v1.json` | §6 | added; MA-20 is in this stage (§6) |

## 0. What I read that shapes the plan

1. **The data thread already steps Executors.** `pass()` steps every Executor and Sink in role-rank order (`crates/ezsdr-kernel/src/coordinator/paced.rs:75-120`, `step()` `:123-135`). Only the class check in `NativeExecutor::prepare` (`crates/ezsdr-exec-native/src/lib.rs:127-133`) keeps the native Executor off a USRP.
2. **M5 confirmed: a device-paced `step` receives a device-time `until` in the Island's primary root.** `pass()` reads `let t = shared.now()` once (`paced.rs:79`) and hands `t` to every instance (`paced.rs:92`, `step(shared, inst, t)` → `guard.step(t)` at `:126-127`). `Shared::now()` is `TimePoint::new(self.primary, self.now_ticks())` (`state.rs:400-402`); `now_ticks` reads `self.time.now(self.primary)` (`state.rs:406`). `primary` is the Authority's `primary_root()` (`pipeline.rs:119-151`), which for the UHD Module is the device root (`crates/ezsdr-radio-uhd/src/authority.rs:230-232`: `self.root`; `now(root)` is the extrapolated device time, `:242-256`). The orderly cleanup tail's one round is stepped at `shared.now()` too (`stepping.rs:392`, `round(shared, shared.now(), true)` inside `drain_cleanup`, `:378`). Consequences recorded in §1: the stamp is the **pass's** instant (read once per pass, so every miss of one pass shares it, and it is at or before the instant the slow step began).
3. **`now(host.monotonic)` is the real clock on a device-paced Authority** (`authority.rs:149-152` `host_ns() = built.elapsed()`; `ManualTimeAuthority` outside `FreeRunning`: `time/authority.rs:266-280`). So an exact miss boundary cannot be end to end on a FakeDevice. Exact boundaries run in `ezsdr-exec-native`'s harness with `ManualTimeAuthority` in `Pacing::FreeRunning` (its `host.monotonic` is wholly manual, advanced with `advance_to(TimePoint(HOST_MONOTONIC, ns))`, `time/authority.rs:194`) while `PrepareContext.class` is set independently (the harness already does, `tests/native_executor.rs:150-185`). End-to-end tests assert only what a certain miss or a scripted count decides.
4. **Counter rows are planned from the Spec at `prepare`** (KC-8; `pipeline.rs:500-565`). A pair that is not planned falls into RS-33's fallback row. So `pipeline.rs` adds one `(Component{island,c}, PROCESSOR_DEADLINE_MISS)` pair per placed component that declares a budget, in device-paced classes only (answer 3).
5. **A handle is scoped to the view that minted it** (`event.rs:869-885`). A NativeExecutor serves several Islands, each `prepare` with its own view (`pipeline.rs:586-613`, `collector.view(source)`); the Executor keeps `(view, handle)` per component.
6. **A hot payload is a JSON array of bytes** (`event.rs` `tag()`); the precedent is the Radio Vocabulary's `to_hot`/`from_hot`/`from_payload` (RM-24, `crates/ezsdr-radio/src/lib.rs:630-655`). The Kernel type is `ProcessorDeadlineMissPayload { budget_ns: u64, elapsed_ns: u64 }`, 16 bytes little-endian, budget first.
7. **KC-21a waits in real time** (`paced.rs:207-236`, `Instant::now()`, 5 s `DEFAULT_HOST_BUDGET_NS`, `coordinator/mod.rs:~347`). B7 pays the real 5 s (answer 1); the verdict never depends on elapsed time.
8. **A Session cannot place a component.** `implicit_spec` derives no graph (`session.rs:447-480`, row 1 `continue`s an Island's executor), so an Island naming a component fails MA-39 through `connect`; a Spec Run's `submit` returns `NotSession` (`coordinator/mod.rs:536-541`). Hence §3a.
9. **UHD judges `DropAndFlag` at Provider receipt** (M3): `crates/ezsdr-radio-uhd/src/provider/control.rs:531-540`: `lead = core.device_lead()` (`:531`, `core.rs:1009` = `DEVICE_LEAD_NS` = 2 ms, `profile.rs:11`), `receipt = core.now()` (`:532`, `core.rs:985`, root ticks), `now = timeline::decided_at(receipt, clock.origin, lead)` (`:533`, `crates/ezsdr-radio/src/timeline.rs:334`: `now.max(origin - lead)`), then `late_policy.decide(…, target, now_k, min_lead = DEVICE_LEAD_NS)` (`:540`, `crates/ezsdr-kernel/src/stream/burst.rs:104-121`: on time iff `target − now_k ≥ 2 ms`, else `Drop{late_by}` for `DropAndFlag`). The **5 ms** is the declared command lead (device lead + delivery allowance, `x3xx::timing`), which only `RejectAtPlan`'s plan-time check reads (`pipeline.rs:~810`); it is not the booking boundary of a Module's `DropAndFlag` burst. The kernel's admission converts the PONG's target from the receive clock to the transmit clock before the Provider sees it (`admission.rs:114`, `admit_burst_target`).

## 1. Decisions the plan fixes (each testable)

- **Miss rule:** `elapsed_ns > budget_ns` is a miss; exactly the budget is not.
- **What `elapsed` includes:** the `host.monotonic` difference around one `Component::step` call only: not the Executor's submission of the Actions that step pushed (NX-6), not time earlier components or Sinks took in the pass, not the drain. It includes whatever the component waits for. The Executor reads the clock exactly twice per budgeted component step in a device-paced class, never for an unbudgeted component, never in Simulation (B2/B5 count the reads).
- **Stamp (M5, decided):** `Event.time = until`, the argument of `Executor::step`, a `TimePoint` in the Island's primary root. Not `host.monotonic`: KC-42's exact conversion (`ending.rs:443-466`, `record_marks`) then marks the captures open at that device time, and an unconvertible stamp would mark every capture. `until` is the pass instant, so a capture that opens after the pass began but before the slow step ended is not marked; the KL says so.
- **Source:** `Component { island: IslandId, component: Ident }`, built from `ctx.source` (an `Island{island}`), not from `IslandDecl.id` (NX-4 step 3: the Executor formats no source). `prepare` returns `Rejected` when a component declares a budget in a device-paced class and `ctx.source` is not an `Island`.
- **Admission (B9, decided):** a view rooted at `Island{i}` admits `Component{i, c}` only when `c` is placed in that Island, otherwise `EventSourceOutsideRoot`. The view gets the Island's component ids when the collector mints it: one `BTreeSet<Ident>` field on `SinkView` (`event.rs:~866`, the only struct), a `view_of_island(island, components)` constructor beside `view` (`event.rs:~859`), the call at `pipeline.rs:613` (the `components` map is already built at `:588-590`), and the check beside `covers` in `SinkView::resolve`/`check_root` (`event.rs:~877,~914`): about 25 lines. `view(root)` keeps its signature (12 callers in tests) and gets the empty set, so every `Component` is refused through it. This is a small set in the view: no open question.
- **Cleanup tail (decided):** every `step` in a device-paced class is measured, the orderly cleanup tail's included (`stepping.rs:392`); the Executor holds no state that tells them apart. B3t pins that a slow tail step emits one miss.
- **Device-paced predicate:** one `ExecutionClass::device_paced()` helper (`module_api.rs`, beside `may_claim_determinism`, `:183`): HardwareInLoop or Hardware. Callers: `Shared::device_paced` (`state.rs:477`), the new row planning in `pipeline.rs`, the Executor. A pure test pins the four-class table. The UHD Module has a fourth copy (`crates/ezsdr-radio-uhd/src/provider/mod.rs:616`); the plan leaves it (outside this stage's files) and lists it in §7-5.
- **Severity:** `Warning` (RS-28). **An emit that fails** (`ForeignEventHandle`, `PayloadTooLarge`) is a step error `Internal`, never swallowed.
- **State:** one `Slot { component, budget: Option<Budget { ns, view, handle }> }` per component in the existing `BTreeMap<Ident, _>`; the class is recorded once at `prepare` (`paced: bool = ctx.class.device_paced()`).
- **Class check after the change:** Simulation, HardwareInLoop and Hardware accepted; RealtimeEmulation `Unsupported` naming NX-4. `rt_policy`/`affinity` stay refused by KC-2a (kernel).
- **Clock failure** in a device-paced class: `step` returns `ModuleErrorKind::Internal`; unreachable with a conforming Authority (TM-16a); no test, stated.

## 2. Where each test lives

| Level | File (new unless stated) | Why there |
|---|---|---|
| Pure decision | `crates/ezsdr-exec-native/src/lib.rs` `#[cfg(test)] mod` (`is_miss`); `crates/ezsdr-kernel/tests/processor_deadline_miss.rs` (payload, `device_paced` table, view admission) | no harness, no clock |
| Bound and rows (crate-private) | `crates/ezsdr-kernel/src/event.rs` `mod tests` (`:1222`, the existing `bound(limit)` helper) | `DeliveryBound` is `pub(crate)` (`event.rs:366`) |
| Executor in the device-paced classes | `crates/ezsdr-exec-native/tests/budget.rs` (own copy of the small harness; a `tests/common/mod.rs` if the copy exceeds ~60 lines) | manual `FreeRunning` host clock, exact boundaries, read counts |
| Coordinator wiring, B7, B8, marks, scripted rows | `crates/ezsdr-kernel/tests/executor_data_thread.rs` (support doubles via `mod support`, own `GatedExecutor`/`ScriptedMissExecutor`/`ThreadSink` doubles) | kernel rules; the kernel crate does not depend on `ezsdr-exec-native` |
| Provider boundary at receipt | `crates/ezsdr-radio-uhd/src/provider/tx/tests/b10.rs` (`mod b10;` beside `mod n99;`, `tx.rs:1621`) | controlled device time (`device_at`, `test_support.rs:399`) |
| FakeDevice end to end | `crates/ezsdr-acceptance/tests/uhd_reactor.rs` (`#[path]` includes of `watchdog.rs` and `run.rs` as `uhd.rs:10-16`; `mod support;`) | native Executor + real responder + capture Sink; not `uhd.rs`/`reactive.rs` |
| X310 | same file, `#[ignore]` | AGENTS §9 hardware-test rule |
| Simulation identity | `crates/ezsdr-acceptance/tests/reactor_budget.rs` | Mock profile as `reactive.rs` does |

Existing tests that change with the code: `nx_04_prepare_cases` (class cases move to `budget.rs`; the rest stays), `ov_22_schema_freeze`, `crates/ezsdr-kernel/tests/kernel_surface.rs` and its allow list (`kernel_surface_allow.txt`: `ExecutionClass::device_paced`, `ProcessorDeadlineMissPayload`, `EventSource::Component`, the `testing` seam, the new probe).

## 3. Test list by sequence

Notation: *Asserts / Observes / Fails when*.

### B1 — HardwareInLoop on the FakeDevice, the responder answers a PING, the Run Completes (M2, M3)

- **Test:** `nx_04_b1_the_responder_answers_a_ping_and_the_pong_is_booked_at_its_target_from_the_received_onset` in `uhd_reactor.rs` (default suite). Rehearsal of B10.
- **Setup:** `experiments::ping_pong("radio", "radio", 1.0e6, ping, pong, offset, TURNAROUND_NS, "send_asap_and_flag", capture, …)` with `pinger == responder_radio` (one resource key; fan-out of `radio.rx0` to `rec` and `responder`, SC-22). **Failing-first check (answer 6):** the implementer first runs `validate` on this Spec and the profile with a stub; if it is refused the plan is amended before anything else (Spec shape written by hand, ~40 lines of JSON). Profile = `rig::uhd_profile(dir, false, envelope())` plus an `exec` binding (`ezsdr.exec.native`) and an Island `placements.islands` entry for `responder` plus a link placement `radio.rx0 -> responder.rx`; assembly = `rig::assemble_on(profile, inputs, fake())`, then `assembly.executors.insert("exec", NativeExecutor::new(vec![responder::implementation()]))` as `reactive.rs:111` does (Q5: no `rig.rs` change). FakeDevice `ClockMode::Manual` as `uhd.rs:44-49`.
- **End of the Run (M2):** the test appends a schedule entry to the Spec JSON (no `src/` change): `{ "at": {clock: "radio", offset_ticks: offset + turnaround_ticks + capture margin}, "action": {"kind": "stop"} }` (`Action::Stop{target:None}`, `stepping.rs:486-489` requests `Completed`). The capture length is chosen so the capture ends after the PONG's return.
- **PONG quieter than the threshold** (0.1 vs 0.02 power 0.01 < threshold), the PING louder (0.5): the loopback returns the PONG to the responder, which must not answer it again (rearm 100 samples). State in the test.
- **Asserts:** (1) the radio's `ezsdr.radio.uhd.bursts` section has exactly two records; the PONG record's `requested_target` (or `target` when it was not moved) converted to the receive SampleClock by the Manifest's `sample_clocks` row (arithmetic of `uhd_59_a_scheduled_burst_is_recorded`, `uhd.rs:263-269`) equals `onset + turnaround_in_samples`, where `onset` is the first capture sample above the threshold, read from the capture artifact and its `continuity` (the **received** PING onset, not the scheduled PING target; the one pure function `pong_expectation(onset, turnaround_ns, rate)` also used by B10 and unit-tested alone in the same file); (2) `manifest.termination.reason == Completed {}` and the `PROCESSOR_DEADLINE_MISS` rows have `count == 0` (no budget declared).
- **Observes:** `BurstRecord.target`/`requested_target`, clock records, capture bytes and continuity, termination, `manifest.events.counters`.
- **Load behaviour (M3, stated):** the long case uses `send_asap_and_flag`, so a host stall that makes the PONG late moves it instead of dropping it, and the assertion reads `requested_target` (the responder's intent), which a stall does not change; the boundary itself is not pinned here but in B10-P and B1c. The failure message prints any PONG `TIME_ERROR` so a load flake is identifiable.
- **Fails when:** the Executor still refuses the class (no PONG); the turnaround is applied in the wrong domain or from the scheduled rather than the received onset; a second PONG appears (rearm broken); the Run does not complete (no `Stop` effect) or ends `Stopped{client}`.

### B1b — the class is refused where it should be

- **Tests:** `nx_04_the_device_paced_classes_are_accepted_and_realtime_emulation_is_not` in `budget.rs` (replaces the class half of `nx_04_prepare_cases`), and `execution_class_device_paced_table` in `processor_deadline_miss.rs` (pure: Simulation/RealtimeEmulation false, HardwareInLoop/Hardware true).
- **Asserts:** `prepare` with HardwareInLoop and Hardware returns `Ok`; RealtimeEmulation returns `Unsupported` whose message names NX-4; Simulation `Ok`.
- **Fails when:** the check is `== Simulation` (old), accepts one of the two, or accepts all four. Rows PB01-PB03.

### B1c — the short case: a PONG whose target is inside the device lead is dropped, PONG-specific (M3)

- **Test:** `uhd_b10_a_pong_inside_the_device_lead_is_dropped_with_its_own_time_error` in `uhd_reactor.rs` (default suite). Same Spec as B1, `late_policy = "drop_and_flag"`, `SHORT_TURNAROUND_NS = DEVICE_LEAD_NS / 2` (`ezsdr_radio_uhd::profile::DEVICE_LEAD_NS`, `profile.rs:11`, public), the Run ended by the same scheduled `Stop`.
- **Always late by construction:** the PONG's target is `onset + 1 ms`, and the Provider's receipt of the Action cannot precede the onset's arrival on the device clock, so `target − receipt ≤ 1 ms < 2 ms` whatever the host load (`control.rs:531-540`).
- **Asserts:** (1) exactly one `radio.TIME_ERROR` with `outcome == "drop"` whose payload `target` equals the PONG's target (the PING, `send_asap_and_flag`, may carry its own `TIME_ERROR{send_asap}`; the filter is by outcome and target); (2) the bursts section has one record (the PING): no PONG was booked.
- **Fails when:** a late drop-policy PONG is booked or sent anyway; the drop is silent (no event); the event names another target.

### B10-P — the Provider-receipt boundary, both sides, controlled receipt time (M3)

- **Test:** `b10_a_drop_and_flag_burst_is_booked_at_exactly_the_device_lead_and_dropped_one_sample_before` in `crates/ezsdr-radio-uhd/src/provider/tx/tests/b10.rs`. Rig of `ur_21_s6_a_late_drop_and_flag_booking_is_dropped_before_the_overlap_is_judged` (`tx.rs:2556`): FakeDevice `ClockMode::Manual`, `rig_on_inputs`, `clock_guard`; single-threaded; device time moves only through `device_at(&core, &time, &device, ticks)` (`test_support.rs:399-405`), so the receipt time `core.now()` at `control.rs:532` is exactly the value the test set and nothing sleeps. 1 MS/s: 200 root ticks a sample, lead 400 000 ticks = 2 000 samples.
- **Cases:** receipt at device time `T_r` (a nonzero value ahead of the origin so `decided_at = T_r`); a `DropAndFlag` burst (PONG-shaped: `repeat = false`, a 40-sample waveform) at `k_on = now_k + 2000` and, in a fresh rig, at `k_on − 1`.
- **Asserts:** `k_on` is booked (held key `k_on`, no `TIME_ERROR`); `k_on − 1` is not booked and yields exactly one `radio.TIME_ERROR` with `outcome == "drop"`, `late_by_ns == 1000` (2 ms − 1 999 µs) and payload `target == k_on − 1` (its own target).
- **Origin side:** the TX-origin half of `decided_at` stays with `ur_21_a_burst_before_its_clock_s_origin_is_late` (`control.rs:1193`); the implementer confirms it pins the origin and, if not, adds the case to `b10.rs`.
- **Fails when:** the lead is compared with `>` (booked at `k_on` fails), the lead is the 5 ms command lead (`k_on − 1` is booked), or the drop is silent. Mutation rows PB24, PB25 (§5).

### B2 — Simulation: a declared budget changes nothing

- **Test 1:** `nx_09_a_declared_budget_is_not_checked_or_timed_in_simulation` in `budget.rs`. Class Simulation, budget 1 ns, a counting wrapper `CountingTime` around `ManualTimeAuthority` (delegating `TimeAuthority`, ~30 lines, counts `now(HOST_MONOTONIC)`), the component's step advances `host.monotonic` by 10 s; five steps.
- **Asserts:** the planned `(Component{..}, MISS)` row has `count == 0` after five steps (the row is built into the harness's collector so a stray emit would count), the step returned `Ok`, and the counting wrapper saw **0** `host.monotonic` reads from the Executor.
- **Fails when:** the Executor times in Simulation (PB06), or reads the clock for nothing.
- **Test 2:** `nx_09_a_budgeted_simulation_run_equals_an_unbudgeted_one` in `reactor_budget.rs`. `experiments::ping_pong` on the Mock profile as `reactive.rs` does (not touching it), two Runs of the same Spec: one whose responder descriptor carries `"timing": {"budget": {…1 ns…}}` (JSON shape of `RelativeBudget`, `time/point.rs:225-241`), one without.
- **Asserts:** `rig::determinism_projection` of the two Manifests equal after normalising the document identity (the `spec` section's hash and anything derived from the descriptor bytes: the implementer lists the exact fields it removes in the test and why), including the same Actions and ids; and the budgeted Manifest's `events.counters` has no `Component` row.
- **Why a baseline and not two budgeted Runs (Sol):** two budgeted Runs agree after one deterministic regression; the unbudgeted Run does not carry the budget at all.
- **Fails when:** a Component row or event appears in Simulation, or a budget changes a Simulation Run (NX-9, PO-11). Rows PB06, PB16.

### B3 — one step takes B + δ: payload, source, stamp (M5)

- **Test (harness):** `nx_09_a_step_over_its_budget_emits_one_event_stamped_at_until_with_the_budget_and_the_elapsed_time` in `budget.rs`. Class HardwareInLoop, `FreeRunning` manual authority **with `host.monotonic` seeded to 5 000 000 000** (so `after` is not `after − before`), budget B = 1 000 000 ns, the scripted component advances `host.monotonic` by B + 7 inside its one step. The harness calls `step(until)` with `until = TimePoint::new(ROOT, 1_234_567)`, a primary-root instant that equals neither host reading.
- **Asserts:** (1) one drained body of kind `ezsdr.PROCESSOR_DEADLINE_MISS`, source `Component{island: <ctx.source's island>, component: "c"}`, severity Warning; (2) `body.time == until` exactly (value 1 234 567 and domain `ROOT`, not `HOST_MONOTONIC`); (3) `ProcessorDeadlineMissPayload::from_payload(&body.payload) == { budget_ns: B, elapsed_ns: B + 7 }`.
- **Observes:** `EventCollector::drain` on the harness's collector (planned pair + registered kinds as `pipeline.rs:560-566` builds them) and the decoder.
- **Fails when:** the stamp is the end instant or any `host.monotonic` value (PB26), the payload carries the end instant (PB05), the two numbers are swapped (PB08), the source is the Island, the source island is `IslandDecl.id` (PB09; the harness's source island 100+n differs from the Island's id, `native_executor.rs:174-178`), or two events are emitted per step.

### B3m — the stamp marks only the artifacts open at it, and the Run goes on (M5)

- **Test:** `rs_30_a_miss_stamped_at_the_pass_instant_marks_only_the_artifacts_open_then_and_the_run_continues` in `executor_data_thread.rs` (kernel; a Spec Run on the `paced()` rig, `executor_docs()`-shape with one budgeted component). Executor double `ProbeExecutor::emitting_from(Component{island, c}, MISS, Warning)` (`run_doubles.rs:1401`, emits once at its first `step` with `time: until`, `:1498`; the view admits it by B9 and the pair is planned by PB12). `RecordingSink::returning_spans(&[(-10, -5), (-10, i64::MAX / 2), (i64::MAX / 4, i64::MAX / 2)])` (`run_doubles.rs:1096`) returns **three artifacts**: spans in the primary root that end before, contain, and open after any non-negative pass instant: no timing decides which is which.
- **Asserts:** (1) artifacts 0 and 2 have no marks; artifact 1 has exactly one mark, kind MISS, `time == TimePoint(primary, u)` where `u` is the number in the double's first probe line `x:step:{u}` (the pass that emitted); (2) after the delivery, the probe shows at least two more `x:step:` lines (the data thread kept stepping), and `finish` yields `Stopped{Client}`, not `Failed` and not `Stopped{Policy{..}}`.
- **Observes:** `manifest.artifacts[...].marks`, the probe lines, the termination.
- **Fails when:** the mark lands on a capture not open at the stamp (RS-30/KC-42 broken), the event's reaction was changed to Stop/Abort (`policy.rs:79`), the Executor's view refuses the source (the Run fails).
- **FakeDevice companion (certain miss, a later milestone):** `a_miss_marks_the_open_capture_and_the_pong_is_still_booked_and_the_run_completes` in `uhd_reactor.rs`. The real responder wrapped as `reactive.rs:74` wraps it, with a descriptor budget of 1 000 ns; the wrapper's `step` calls the inner `step` and then spins on `ctx.time.now(host.monotonic)` until 2 000 ns past entry (a monotonic wait on the Authority's own clock, not a `sleep`; the miss is certain whatever the host speed). Same schedule as B1.
  - **Asserts:** (1) the capture's `marks` is non-empty and every mark's kind is MISS, each mark's `time.domain()` the Manifest's primary-root domain; (2) the PONG record exists at the B1 target and the termination is `Completed {}` (the Run reached its milestone); (3) the `Component` row's `count ≥ 1`.
  - **Fails when:** the Run reaction stops the Run; the event reaches the collector under a kind that is not registered (no mark); the stamp is in `host.monotonic` (the domain assert).
- Rows PB04, PB05, PB08, PB09, PB26.

### B3t — the cleanup tail step is measured like any other (decided)

- **Test:** `nx_09_a_step_on_the_finishing_thread_after_the_join_is_measured_like_a_data_thread_step` in `uhd_reactor.rs`. The wrapper of B3m, changed: it is slow only in a step whose thread is not the data thread (`thread::current().name() != Some("ezsdr-data")`, `paced.rs:34`), and counts such steps.
- **Asserts:** (1) the tail steps counted `n ≥ 1` (vacuity guard: the orderly tail's round steps the Executor once, `stepping.rs:392`); (2) the `Component` row's `count == n` exactly (every slow step was a tail step and each emitted one miss) and the row's delivered MISS bodies are not fewer than `min(n, N)`.
- **Fails when:** the Executor measures only inside the data thread's pass or keys its timing by thread, or drops the miss because the collector is sealed (the tail precedes step 5's seal, `ending.rs:~436`).

### B4 — exactly B, B − 1 and B + 1

- **Pure:** `is_miss_is_strictly_greater_than_the_budget` in the crate's unit module: `(b, b) → false`, `(b − 1, b) → false`, `(b + 1, b) → true`, `(0, 1) → false`, `i64::MAX` against 1 → true; a negative difference (not producible by a conforming clock) is not a miss; the difference is a `checked_sub`.
- **Wired:** `nx_09_the_boundary_is_pinned_through_the_executor` in `budget.rs`: three steps of exactly B, B − 1, B + 1 on the manual clock.
- **Asserts:** the row's count is 1 and the payload's `elapsed_ns == B + 1`.
- **Fails when:** `>` becomes `>=` (PB04) or the elapsed is read at the wrong instants.

### B5 — no declared budget, a long step

- **Test:** `nx_09_a_component_without_a_budget_is_not_timed` in `budget.rs`: HardwareInLoop, `ComponentTiming::default()`, a step that advances the clock by 1 hour, the manual clock seeded nonzero.
- **Asserts:** (1) no `Component` row exists in a collector built with the pairs the coordinator would plan for this Spec, and the fallback row's `count == 0`; (2) the counting `TimeAuthority` of B2 saw **0** `host.monotonic` reads from the Executor for this component.
- **Fails when:** a missing budget is treated as zero (PB07) or the Executor reads the clock for components it does not check.
- **Also at prepare:** a descriptor with a budget and no `rt_policy` in the Island is accepted (MA-39 requires a budget only when `rt_policy` exists, `plan/islands.rs:81-83`).

### B6 — two components in one Island, A over the bound, then B (M6)

Three levels, none with a wall clock:

1. **The bound, crate-private:** `rs_34a_components_of_one_island_have_rows_of_their_own` in `event.rs` `mod tests`. A collector with `(Component{i,a}, MISS)` and `(Component{i,b}, MISS)`, `bound(3)`; `admit(row_a, None, false)` eight times, then `admit(row_b, …)` once.
   - **Asserts:** A: three `Deliver`, then one `Omit{first: true}` and four `Omit{first: false}` (3 delivered, 5 omitted); B: `Deliver`. `omitted_notice(row_a, t)` names `{"source": Component A, "kind": MISS}` (`event.rs:775-789`).
   - **Fails when:** both components share one row (B omitted), or the pair is unplanned and both fall to the fallback row.
2. **Through the Run, scripted:** `rs_34a_a_run_delivers_three_of_a_components_eight_misses_and_the_next_components_first` in `executor_data_thread.rs`. A new double `ScriptedMissExecutor` (own file) emits `Component{i,a}` MISS eight times (one per `step`) and then `Component{i,b}` once through the view's hot path (`resolve` + `emit`, 16-byte payload), counting its own steps, with the profile's `ezsdr.events.delivered_per_source_kind = 3`; two budgeted components in one Island (the pairs planned by PB12). No clock: the counts are scripted.
   - **Asserts:** in the Manifest, row A `count == 8`, `omitted == 5`; delivered A bodies exactly 3; exactly one `ezsdr.EVENTS_OMITTED` whose payload names A's row; row B `count == 1`, `omitted == 0` and its body delivered.
   - **Fails when:** one row per Island, the pair unplanned, or any limiter other than the Kernel's changes the counts (equal to levels 1's numbers exactly).
3. **The Executor adds no limiter:** `nx_09_the_executor_emits_every_miss_it_sees` in `budget.rs`: harness, HardwareInLoop, scripted elapsed: component A over budget in 8 steps (one step under budget between two of them), B over budget in 1 step.
   - **Asserts:** the collector's rows count A == 8 exactly and B == 1 exactly (counted at emit, before any bound).
   - **Fails when:** the Executor suppresses repeats (a limiter at 3, 8 or any value below 8) or merges components into one row. Rows PB10, PB12, PB27 (§5).

### B7 — a step blocks the data thread past `DEFAULT_HOST_BUDGET_NS` while the client submits (pin of today) (M1)

- **Test:** `kc_21a_an_executor_step_that_blocks_the_data_thread_fails_a_client_submit_in_abort_mode` in `executor_data_thread.rs`, on the Session fixture of §3a. Executor double `GatedExecutor` whose step blocks on a `Gate` until the test opens it; a `RecordingSink` bound to output `rec`; the client calls `submit` of a Sink verb (`sweep`, the pattern of `rs_16_a_sink_action_the_freeze_discards_is_undelivered`, `device_paced.rs:1060-1080`) addressed to `rec`. The Sink is stepped after the Executor in the same pass (role rank), so its `recv()` never runs while the Executor blocks.
- **Sequence (M1):** the client `submit` is made on a worker thread; the real 5 s elapses in `wait_finished` (`paced.rs:207-236`), which requests `Failed` in Abort mode; the test waits for the abort observation (the probe line `radio:stop`, 60 s as an infra expiry), **then** opens the gate (cleanup's step 3 joins the data thread, so the Provider stops only after the held step returns: KC-46c), then joins the worker and takes the Manifest.
- **Asserts:** (1) `manifest.termination.reason` is `Failed { stage: Run, reason }` with `reason` beginning `"KC-21a: <first fragment of the sink> did not finish its Actions within 5000 ms"`; (2) the abort mode: the probe shows `rec:stop:Abort` and the recorder's artifact is `partial`; (3) the queued Action's id is in `manifest.termination.undelivered`; (4) the Sink never took it (no `rec:action:` line).
- **Does not assert elapsed time** (the verdict only; the real 5 s is the price, answer 1; no testing override in production code).
- **Fails when:** the blocked Executor becomes invisible to the wait (no abort), the abort is an orderly stop, the Action is silently dropped, or the cleanup waits for the blocked step instead of abandoning it (the test would hang until the gate; it is opened only after `submit` returned, so a cleanup that waits deadlocks the worker and the test fails by its 30 s join expiry, not by an oracle).
- **Native variant:** none (a real 5 s for no new assertion, §9).

### B8 — stop and cleanup while the data thread is inside an Executor step (M4)

- **B8a, kernel, forced race:** `kc_46_finish_while_the_data_thread_is_inside_an_executor_step_joins_it_before_any_stop_and_cleans_up_once` in `executor_data_thread.rs`. `GatedExecutor` records `(call, thread id, lock_record::held())` for `prepare`, `step`, `stop`, `cleanup` in one shared log; its first `step` signals `entered` and blocks on a gate. The test runs `finish` on a second thread. A new test-only hook `Probe::on_drain_cleanup(hook)` (`start_probe`, modelled on `on_cut_done`, §3a) fires on the finishing thread at the entry of RS-6 step 3's `drain_cleanup` (`stepping.rs:378`, before `stop_data_thread` at `:383`); the test opens the gate only after that hook has fired **and** a bounded negative window: it waits up to 200 ms for a `stop`, a `cleanup` or the Manifest, expects none, and records that none arrived while the step was held (an in-step flag on the log). The hook fires on every call of `drain_cleanup` (once per fragment); the first one's call joins. With the join, `finish` is parked in `stop_data_thread`'s `join` (`paced.rs:~53`) while the step is held; without it, `finish` goes on to `try_slot` the held Executor and stops it. The 200 ms only bounds how fast a missing join is caught; correct code passes at any value. Before `finish` the test also reads the `step` entry's `held` record (PB29's direct observable).
  - **Asserts:** (1) the log shows `stop` and `cleanup` once each, `stop` before `cleanup`, and both after the `step` that was gated returned; (2) `manifest.cleanup_failures` is empty (no "KC-39: … still held by an abandoned cleanup step", which is what a missing join produces, `ending.rs:~417`); (3) thread ids: every `step` of the Executor and of a `ThreadSink` wrapper (delegating `Sink`, records `thread::current()` in `step`) during RUN are one id with the name `"ezsdr-data"`; `stop` and `cleanup` ran on the finishing thread, which is a different id.
  - **Fails when:** the join is removed or moved after the Executor's stop (PB28), a stop overlaps a step, `cleanup` runs twice, the Executor has a thread of its own (the id/name assert), or a hold of the coordinator's lock around a call.
- **B8b, detached lease expiry while a pass is gated:** `kg_02_a_detached_lease_expires_after_a_gated_pass_with_no_handle_call` in the same file. A Session fixture with `Lease::detached(ttl, …)` and `ManualHost` (the pattern of `detached_session`, `device_paced.rs:519-530`, `FakeHostClock` as the Run's host clock), the Executor's step gated; `run.disconnect()` starts the TTL; the clock is advanced past the deadline **while the step is held**.
  - **Asserts:** (1) while gated, the Provider has not stopped (`radio:stop` absent; the blocked pass delays the expiry check, `paced.rs:67-72`, which is the ceiling the KL names); (2) after the gate is opened, `probe.wait_for("radio:stop")` succeeds with **no** call on the `RunHandle` in between (the test thread makes none: `check_lease`, `mod.rs:606`, is the handle-side check and must not be what stops the Run); (3) the Manifest's termination is `Stopped { LeaseExpiry {} }`.
  - **Fails when:** the expiry is left to handle calls, or the data thread's check was moved so that a gated pass loses the deadline. No new mutation row: the data-thread check's existing rows (`kg_02` family) kill its removal; this test adds the two-sided blocked-pass assertion.
- **B8c, the lock probe at the actual timing call:** `kc_24a_a_native_component_reads_host_time_under_no_coordinator_lock` in `uhd_reactor.rs`. The assembled `Assembly.authority` (`coordinator/mod.rs:374`, a pub field) is replaced by a `HeldAuthority` wrapper (~35 lines: `Authority` over the original, handing out a wrapped `TimeAuthority` whose `now(HOST_MONOTONIC)` records `(thread name, lock_record::held())` into a shared log; the Module slot lock is not recorded and KC-24a permits it, `design/06-kernel-coordinator.md:331`). The Spec is B3m's budgeted wrapper Run.
  - **Asserts:** the log holds at least two reads (a pair per budgeted step) from the thread named `"ezsdr-data"` (vacuity guard) and every one has `held() == Held::default()`.
  - **Fails when:** the coordinator calls the Executor's step under the admission, machine, freeze or state lock (PB29: a lock taken around `step` in `pass`).
- **B8d, FakeDevice, native, every component once:** `finish_stops_and_cleans_every_component_once_in_id_order` in `uhd_reactor.rs`. Two counting components (atomics in the test's `Implementation::make`, NX-8) in one Island, finish after a scheduled `Stop`.
  - **Asserts:** each component's `stop` and `cleanup` counters are exactly 1, `stop` order `a`, `b`; termination `Completed {}`.
  - **Fails when:** a component is left uncleaned or cleaned twice. `nx_08_cleanup_twice_leaves_no_budget_state` in `budget.rs` asserts a second `cleanup` is a no-op and drops the stored views and handles (PB14).

### B9 — `Component` source outside the Executor's root (membership, decided: refusal)

- **Test:** `rs_32_an_island_view_admits_only_its_own_placed_components` in `processor_deadline_miss.rs`. `view_of_island(Island{i}, {"a"})`: `resolve(Component{i,"a"}, MISS)`, `emit_control` and `emit_answer` with that source are `Ok`; `Component{j,"a"}` (another island) and `Component{i,"b"}` (a non-member) are each `Err(EventSourceOutsideRoot { root: Island{i}, source })`.
- **Also:** a `Node`, `Output` and `Kernel` view refuse a `Component` source (`covers`'s `_ => false` arm); an `Island{i}` view still refuses `Node`/`Output`; `view(Island{i})` (the empty set) refuses every `Component`.
- **Fails when:** the island is compared without the membership (PB30, `true`), the component is compared instead of the island (PB11), an Island root stops admitting its own member.
- **Serialisation:** `EventSource::Component` serialises as `{"kind":"component","island":…,"component":…}`, round-trips, and refuses unknown fields; `ov_22_schema_freeze` once the schemas are regenerated.

### B10 — `#[ignore]` hardware: the responder answers a PING with a timed PONG on the X310 loopback (M3)

- **Test:** `uhd_b10_the_responder_answers_a_ping_on_the_loopback` in `uhd_reactor.rs`, `#[ignore = "bench: X310 loopback, owner confirms the attenuators first"]`; device opened as `crates/ezsdr-radio-uhd/tests/hardware.rs:27-36` does (`EZSDR_UHD_ARGS`, `measurement::guard_open`); it transmits only with `EZSDR_B10_ATTENUATOR_CONFIRMED=1` (the convention of `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED`, `hardware.rs:1748`), set after the owner confirms (handoff §2).
- **Shape:** the B1 Spec and `late_policy = "send_asap_and_flag"` with a real device. **Expectation computed from the received PING onset (M3):** `pong_expectation(onset, TURNAROUND_NS, rate)` with `onset` the first capture sample above the threshold; the PONG record's `requested_target` equals it (the requested target, not the booked one). **Loopback delay is measured, not assumed:** `D = onset − PING_target_in_the_receive_clock` read from the same Run's PING record and capture; the PONG's energy onset in the capture must lie within `PONG_TOLERANCE_SAMPLES` of `pong_target + D`. No `START_LEAD_SHORT`, `LATE_COMMAND`, `TIME_ERROR` and no MISS.
- **Values the bench fixes (INFERRED until then; `bench/<date>-b10/` records conditions):** `TURNAROUND_NS`, `REACTION_BOUND_NS`, `PONG_TOLERANCE_SAMPLES`. The brief's VERIFIED lead facts concern the declared command lead (5 ms for `RejectAtPlan`) and a receive start lead; the PONG's booking boundary is the **device lead 2 ms at Provider receipt** (§0-9), so the requirement is `TURNAROUND_NS ≥ REACTION_BOUND_NS + DEVICE_LEAD_NS + margin`. `REACTION_BOUND_NS` (receive packet delivery `rx_latency` 2-4 ms, block duration, one data-thread pass) is INFERRED. A starting `TURNAROUND_NS` of 20 ms is swept at {10, 20, 50 ms} with ≥ 10 trials each before it is fixed, at 1 MS/s only; other rates need their own sweep (AGENTS §9).
- **Default-suite rehearsal of that rule (both sides):** `uhd_b10_the_turnaround_constants_respect_the_device_lead` in `uhd_reactor.rs`: pure; asserts `TURNAROUND_NS ≥ REACTION_BOUND_NS + DEVICE_LEAD_NS` and `SHORT_TURNAROUND_NS < DEVICE_LEAD_NS` (both from `ezsdr_radio_uhd::profile::DEVICE_LEAD_NS`), so a change of the Provider's lead or of the constants turns it red without hardware; the Provider's exact boundary is B10-P, the dropped short case B1c, the long case B1.

## 3a. Test-only code the plan needs (all behind the `testing` feature, none in the shipped surface)

1. **Session fixture with an explicit Spec (M1):** `pub fn connect_explicit(spec_doc, profile_doc, assembly, lease) -> Result<RunHandle, SpecError>` in `coordinator/mod.rs` beside `connect` (`:488-504`): `connect`'s tail (`sections(...)`, `pipeline::assemble(RunKind::Session, ...)`, `pipeline()`, `settle()`) factored into one private function the two share, about 12 lines moved or added. B7, B8a, B8b use it so a Session can place a component.
2. **`Probe::on_drain_cleanup(hook)`** (B8a): a field in `Shared` (like `cut_done_hook`, `state.rs`), the install method, `reach_drain_cleanup(shared)` and one call as the first line of `drain_cleanup` (`stepping.rs:378`): about 15 lines, inert without a hook.

## 4. Other tests the code needs

- **Per-Island handle scoping:** `nx_04_two_islands_each_emit_through_their_own_view` in `budget.rs`: two views of one collector (`view_of_island` for each Island), a component on each, both miss; each lands on its own `Component{island, ..}` row, no step error. Fails when the Executor reuses one view (PB10: `ForeignEventHandle` becomes a step error).
- **Source not an Island:** `nx_04_a_budget_with_a_source_that_is_not_an_island_is_refused_at_prepare`: `Rejected`, not a panic, not a silent unmeasured component.
- **Submission time is not charged:** `nx_09_the_time_an_action_takes_to_submit_is_not_the_components`: the harness `Submitter` advances the manual clock by 10 s inside `submit`; the step itself took 0; no event. Fails when the measurement spans the submit loop (PB17).
- **Error path:** a component whose `step` returns `Err` is not reported as a miss and propagates; one new assert in the existing `nx_05` cases: no event on the error path.
- **Payload codec (kernel):** `rs_32_the_deadline_miss_payload_is_sixteen_bytes_budget_first`: `to_hot().len() == 16`, `budget` in 0..8 and `elapsed` in 8..16 little-endian; `from_hot` refuses 15 and 17 bytes; `from_payload` reads the array form the drain makes and the object form; `to_hot().len() <= HOT_PAYLOAD_BYTES`.
- **Hot path:** `nx_09_the_miss_is_emitted_on_the_hot_path`: a counting `EventSink` double distinguishes `emit` from `emit_control`; fails when the Executor uses `emit_control` (PB15).
- **Rows planned:** `kc_8_a_budgeted_component_has_its_own_row_in_a_device_paced_run` in `executor_data_thread.rs`: a device-paced Spec Run with two budgeted components and one unbudgeted in one Island under `ProbeExecutor`; `manifest.events.counters` lists exactly `(Component{i,a}, MISS)` and `(Component{i,b}, MISS)` with count 0, none for the unbudgeted one, none for the same Spec in Simulation. Fails when PB12, PB13, PB16.
- **Spec 14 / TM-15 / RS-27 / RS-31 rule tests** named in the changed `*Test:*` lines are the tests above; `rules.py --base b5cb661b` and `rules.py --self-test` must pass. **MA-20's Test line** names `kc_21a_an_executor_step_that_blocks_…` (the step returns within the host budget) and the B3 harness test (a budget miss); "none named" stays for the input and output contract.
- **Policy default unchanged:** `rs_28_policy_defaults_table` and `run_session.rs:443` stay and are named in RS-28's Test line.

## 5. Mutation rows to add (`plan/maintenance/tools/mutations.json`: `id`, `name`, `file`, `old`, `new`, `crate`, `test_bin`, `filter`; anchors are the intended Rust token sequences, to be re-anchored once the code exists; `anchor.py` must match each exactly once; rows run only through `remote_mutate.py`)

| id | file | old → new (intended) | killing test |
|---|---|---|---|
| PB01 | `crates/ezsdr-kernel/src/module_api.rs` | `matches!(self, ExecutionClass::HardwareInLoop \| ExecutionClass::Hardware)` → `matches!(self, ExecutionClass::Hardware)` | `execution_class_device_paced_table`, `nx_04_the_device_paced_classes_…` |
| PB02 | same | → `matches!(self, ExecutionClass::HardwareInLoop)` | same |
| PB03 | `crates/ezsdr-exec-native/src/lib.rs` | `ctx.class == ExecutionClass::RealtimeEmulation` → `false` | `nx_04_the_device_paced_classes_…` |
| PB04 | same | `elapsed_ns > budget_ns` → `elapsed_ns >= budget_ns` | `is_miss_is_strictly_greater_than_the_budget`, `nx_09_the_boundary_is_pinned_through_the_executor` |
| PB05 | same | `after - before` → `after` | `nx_09_a_step_over_its_budget_emits_one_event_stamped_at_until_…` (clock seeded) |
| PB06 | same | `self.paced = ctx.class.device_paced()` → `self.paced = true` | `nx_09_a_declared_budget_is_not_checked_or_timed_in_simulation` |
| PB07 | same | `descriptor.timing.budget.map(\|b\| b.duration())` → `Some(descriptor.timing.budget.map_or(zero, \|b\| b.duration()))` (a missing budget timed as 0) | `nx_09_a_component_without_a_budget_is_not_timed` |
| PB08 | `crates/ezsdr-kernel/src/event.rs` | `to_hot` writes `elapsed` first | `rs_32_the_deadline_miss_payload_is_sixteen_bytes_budget_first` |
| PB09 | `crates/ezsdr-exec-native/src/lib.rs` | island of the component source from `island.id` instead of `ctx.source` | the B3 harness test |
| PB10 | same | `view: ctx.events.clone()` of a component's slot → the Executor's first-prepared view for every component | `nx_04_two_islands_each_emit_through_their_own_view` |
| PB11 | `crates/ezsdr-kernel/src/event.rs` | `(EventSource::Island { island: root }, EventSource::Component { island, .. }) => root == island` → `true` | `rs_32_an_island_view_admits_only_its_own_placed_components` |
| PB12 | `crates/ezsdr-kernel/src/coordinator/pipeline.rs` | skip inserting the `Component` pairs | `kc_8_a_budgeted_component_has_its_own_row_…`, `rs_34a_a_run_delivers_three_of_…` |
| PB13 | same | insert a pair for a component with no budget | the kc_8 test |
| PB14 | `crates/ezsdr-exec-native/src/lib.rs` | `self.components.clear()` in `cleanup` → removed | `nx_08_cleanup_twice_leaves_no_budget_state` |
| PB15 | same | the miss emitted with `emit_control` instead of `emit` | `nx_09_the_miss_is_emitted_on_the_hot_path` |
| PB16 | `pipeline.rs` | plan Component pairs in every class (drop the `device_paced()` condition) | the Simulation half of the kc_8 test and B2 test 2 |
| PB17 | `lib.rs` (exec-native) | measure after the submit loop | `nx_09_the_time_an_action_takes_to_submit_is_not_the_components` |
| PB24 | `crates/ezsdr-radio-uhd/src/provider/control.rs` | `late_policy.decide(&self.core.clocks, at.time_point, TimePoint::new(clock.domain, now_k), Duration::new(HOST_MONOTONIC, DEVICE_LEAD_NS))` min lead `DEVICE_LEAD_NS` → `DEVICE_LEAD_NS + 1_000` (one sample at 1 MS/s) | `b10_a_drop_and_flag_burst_is_booked_at_exactly_the_device_lead_…` |
| PB25 | `crates/ezsdr-kernel/src/stream/burst.rs` | `registry.compare_durations(lead, min_lead)?.is_ge()` → `.is_gt()` (the lead boundary) | the same Provider test; check whether an existing row already kills it before keeping this one |
| PB26 | `crates/ezsdr-exec-native/src/lib.rs` | `time: until` of the miss event → `time: after` (the end instant in `host.monotonic`) | the B3 harness test (stamp value and domain) |
| PB27 | same | an Executor-side limiter: `if misses > 3 { continue }` before emitting | `nx_09_the_executor_emits_every_miss_it_sees` |
| PB28 | `crates/ezsdr-kernel/src/coordinator/stepping.rs` | `super::paced::stop_data_thread(shared);` in `drain_cleanup` (`:383`) → removed (`ending.rs:37` joins again after `run_cleanup`, so only step 3's own join is mutated; without it the Executor's `try_slot` meets the held step) | `kc_46_finish_while_the_data_thread_is_inside_an_executor_step_joins_it_…`; an existing row may already carry the same mutation — the implementer checks its killer set and adds this test to it or keeps both |
| PB29 | `crates/ezsdr-kernel/src/coordinator/paced.rs` | `let mut guard = lock(&shared.executors[i].object);` → `let _held = shared.lock_admission(); let mut guard = …` | `kc_24a_a_native_component_reads_host_time_under_no_coordinator_lock` |
| PB30 | `crates/ezsdr-kernel/src/event.rs` | `members.contains(component)` → `true` | `rs_32_an_island_view_admits_only_its_own_placed_components` |
| PB31 | `crates/ezsdr-kernel/src/coordinator/ending.rs` or `state.rs` | the mark applied to every artifact whatever its span (`record_marks`'s `applies` forced `true`) | `rs_30_a_miss_stamped_at_the_pass_instant_marks_only_…` (artifact 0 must stay unmarked); check against existing KC-42 rows first |

No row for the KC-21a verdict (B7 pins an existing line; the implementer checks that an existing row killed by `kg_04_a_provider_that_never_finishes_fails_the_run` is also killed by the new test before adding one). No row for B8b (§3).

## 6. Spec text, schemas and records that change (listed for the amendments, not edited in this run)

- `design/14-native-executor.md`: Scope; Not-in-scope rows ("device-paced classes: not yet", "run-time check of a budget: not yet" removed); NX-4 (the accepted set; the Component source with the island from `ctx.source`); NX-5 (the timing window around `step`, a sentence); NX-9's scope (determinism is Simulation's; the budget check reads host time); the budget rule (a new rule only if the one-topic format needs it) with `Test:` lines naming the tests above; decision row N4 retargeted; §6 test table rows.
- `design/04-run-and-session.md`: RS-27 (`PROCESSOR_DEADLINE_MISS` emitted by an Executor per component, stamped at the pass instant in the primary root), RS-31 (`EventSource` list), RS-32 (an Island root admits its own placed components); RS-34a/RS-33 by cross-reference only.
- `design/06-kernel-coordinator.md`: KC-8 (the pair for each budgeted component in a device-paced class); KC-46 already says "steps every Executor and every Sink" (confirmed at `:439`).
- `design/01-time-model.md`: TM-15 (a run-time check, measured per `step`; `deadline_from` stays), TM-21 where it names the event; Vision §19's "no Executor checks it yet" line.
- `design/05-module-api.md`: **MA-20 (Fable must-have 3, answer 5; this stage):** "consume every input at or before `until`" applies to stepped classes; in a device-paced class input may stay in the link under its policy, and `step` returns within the host budget (M1); its `*Test:*` line as in §4.
- `schemas/` regenerated, `schema_freeze` green, no `SCHEMA_CHANGELOG.md` entry: **`event`, `manifest`, `dispatched`, `action`, `server/reply_frame`** (all embed `EventSource`, `grep -ln '"island"' schemas -r`), plus the new `processor_deadline_miss_payload.v1.json` (added to the list in `schema.rs`). Stage B lands after #74 and regenerates on its rebase (answer 2).
- `KNOWN_LIMITATIONS.md`: not edited. Draft in §8.

## 7. Open questions I could not settle from the code

1. **Seam instead of `#[cfg(test)]` (B7, B8).** The disposition says an in-crate fixture. A `#[cfg(test)]` unit test of the kernel cannot use the shared doubles: they `use ezsdr_kernel::…` (`tests/support/run_doubles.rs:8-12`), the self dev-dependency (`Cargo.toml:21`), which is a second build of the crate with distinct types; rebuilding an Authority, a device-paced Provider (`ThreadedProvider`, `support/paced.rs:386`), a Sink and an Executor in-crate is a few hundred lines. The plan keeps the test in the kernel crate's `tests/` and adds the fixture as a `testing`-feature `connect_explicit` (§3a), the precedent being `start_probe` (`coordinator/mod.rs:10`) and `lock_record` (`:265`). Needs the orchestrator's one-word confirmation before coding; no other part of the plan depends on it.
2. **Where the `ExecutionClass::device_paced()` helper's fourth copy goes** (`crates/ezsdr-radio-uhd/src/provider/mod.rs:616`): left alone in this stage (the UHD files may change in lane 1). Say if it should move too (a one-line change).
3. **Normalisation list for B2 test 2** (the exact Manifest fields that name the descriptor bytes) is read by the implementer from `rig::determinism_projection` (`rig.rs:247`) and `manifest.rs`; I did not enumerate it.
4. **Whether `experiments::ping_pong` with one radio named twice validates** (answer 6): a failing-first check at the start of the implementation, not a question; recorded so the review sees it.
5. **B10-P's second row (PB25)** may already be killed by an existing row for `LatePolicy::decide`; the implementer checks `mutations.json` for the same `old` before adding it.

## 8. KL draft (for the owner; `KNOWN_LIMITATIONS.md` is lane 1's)

**KL-24, hardware half, replaced.** Symptom: on the USRP, a Session's `run(spec, …)` raises `ezsdr.Rejected` ("KC-37a: a device-paced Session runs no child Run …"). A Spec with an `ezsdr.exec.native` Island now prepares on the USRP (HardwareInLoop and Hardware); in either class an Action addressed to a component (`UpdateParameter`, `SetTimer`, `Stop`) is admitted and then fails the Run ("NX-7: …"), as in simulation, until Phase 10's Executor applies Actions. An Island that declares `rt_policy` or `affinity` is refused on hardware (KC-2a). Title becomes "Child Runs on hardware; components that take Actions". Workaround, Evidence and Status as today, with NX-4 now naming the classes that run.

**New entry, "KL-NN One data thread runs every component and every Sink".**
- **Symptom:** in HardwareInLoop and Hardware, the native Executor's components run on the coordinator's one data thread, the thread that steps every Sink and Executor and drains the events (KC-46); a component that takes long in `step` delays everything after it in the pass, and a step that blocks also delays the Detached Lease's expiry check until it returns. Receive reads stay independent (the uhd-rx thread and the non-blocking HostPool keep reading the device), so a slow component shows as gaps (`GAP_BEFORE`, `RX_OVERFLOW` when the link overflows) and as late bursts (`LATE_COMMAND`, or a dropped burst under `drop_and_flag`), not as a stalled device. With a `timing.budget` declared, each step longer than the budget emits `ezsdr.PROCESSOR_DEADLINE_MISS { budget_ns, elapsed_ns }` from `Component { island, component }`, **stamped at the instant the data thread's pass began (`until`, device time)**; the default reaction marks the artifacts open at that instant and the Run continues. A step that blocks the data thread for longer than 5 s (`DEFAULT_HOST_BUDGET_NS`) while the client submits an Action to a Sink or another Executor ends the Run: `Failed { run }`, "KC-21a: … did not finish its Actions within 5000 ms" (abort mode, so captures not yet written may be lost, INFERRED, RS-8a). A step that never returns also stops the Lease check and RS-6 step 3's join.
- **When:** a device-paced Run that places a native component whose step is slow, blocks, or whose backlog of input is large; a `capture()` or `request()` while it is slow.
- **Workaround:** keep each component's step short and non-blocking (MA-20); declare a `timing.budget` and read `PROCESSOR_DEADLINE_MISS` in the Manifest (counted for every miss, delivered for the first N per component, `EVENTS_OMITTED` names a row that went over N); do not issue client actions while one is known to be slow; judge data loss by gaps and late bursts, not by the miss count (owner, 2026-12-05).
- **What a miss measures:** the time of one `step` call on the host clock, measured for every step in these classes including the orderly cleanup's last round. It does not include the Executor's submission of the Actions that step pushed, time other components or Sinks took earlier in the same pass, or the data thread's drain; a miss says that this component was slow, not that the thread was busy. A backlog shows as one long step. The stamp is the pass's start, so a capture that opens after the pass began but before the slow step ended is not marked.
- **Evidence:** KC-46, KC-21a, KC-36 (`design/06-kernel-coordinator.md`); NX-4, NX-5 and the budget rule (`design/14-native-executor.md`); RS-34a (`design/04-run-and-session.md`); `plan/phase10/reviews/fable-design.md` M1, M4; the B7 test `kc_21a_an_executor_step_that_blocks_the_data_thread_fails_a_client_submit_in_abort_mode` and B8b.
- **Status:** Ceiling until a per-Island or per-component thread exists (Phase 10 does not add one; `Executor::step` takes no Island argument, Fable must-have 2).

## 9. Not planned, on purpose

- Applying Actions (stage C), NX-6/F-1 (C′), `session_spec`, PDU, SampleClock owner, generated waveforms, server and Python.
- A native-Executor variant of B7 (a real 5 s for no new assertion).
- A test for a failing `ctx.time.now` (unreachable with an Authority that governs `host.monotonic`, TM-16a).
- A pass-rate or CPU measure of the data thread, and the bench "submit under a deliberately slow component" (Fable staging note): bench items for the B10 session's README.
- An exact-boundary rehearsal of the long PONG case end to end on the FakeDevice: its device time is the manual clock, which advances in real time while participants idle (`host.rs:20-29` M5), so the receipt instant is not controllable from outside the Provider; the boundary is pinned at the Provider (B10-P) and the end-to-end cases are made immune to load (B1) or always late (B1c).


## Amendments from the B-1 implementation (orchestrator's brief-impl.md; these override the lines above)

- **B3m:** the sink returns three spans `(-10, -5)`, `(-10, i64::MAX/2)` and `(i64::MAX/4, i64::MAX/2)`: the first ended before every pass instant, the second holds every non-negative one, the third opens after every one. Asserts: artifacts 0 and 2 have no marks, artifact 1 exactly one. Rows PB31a (span start ignored) and PB31b (span end ignored) each break one side.
- **B7:** after the client `submit` has been started on its worker thread, the test waits for the abort observation (the probe line `radio:stop`, up to 60 s: infra expiry), and only then opens the gate; then it joins the worker. The real 5 s is KC-21a's own and decides nothing; the verdict is the probe lines and the Manifest.
- **B8a:** the test waits up to 200 ms for a `stop`, a `cleanup` or a `cleanup_failures` entry after `test:drain_cleanup` fired while the gate is closed, then opens the gate; an in-step flag on the timeline records whether a `stop` or `cleanup` arrived while a step was in progress, and the test asserts it never did. The 200 ms only bounds how fast a regression is caught: a correct tree passes at any value, a broken join is caught on the next run.
- **PB24:** the anchor is `ClockDomainId::HOST_MONOTONIC` (control.rs, around line 540) as it stands in the code at B-3; the implementer re-anchors the row and checks it with `anchor.py` once the code exists.
- **PB34 (B-1 fix round):** killed directly by `rs_34a_a_run_delivers_three_of_a_components_eight_misses_and_the_next_components_first`, which resolves both components in `prepare`: a view without members fails the Run at prepare and the fixture's `Running` assertion fails. No `"kill": "bound"`. PB35 (empty member set) is the same outcome and is deleted.
- **PB36 (new):** `rs_32_each_islands_view_admits_the_components_placed_in_that_island_only` places `c1` on Island 0 and `c2` on Island 1 of one Executor and records each Island's verdicts at `prepare`; the row hands every view the union of the Spec's components.
- **B8b:** the check that the held pass has not stopped the Run is a 200 ms bounded negative window, as B8a's.
- **Payload:** the Manifest holds a hot-path miss as the array of 16 bytes; `ProcessorDeadlineMissHotPayload` and `schemas/processor_deadline_miss_hot_payload.v1.json` describe it (RS-32b); `from_payload` reads both forms.
