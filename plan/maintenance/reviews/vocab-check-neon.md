### Failure scenarios and findings

#### 1. `uhd-rx` emits `LATE_COMMAND` with `applied: origin` for a late-booked segment that never started
- **Failure scenario:** A timed `start_rx(at = 15 ms, samples = 2)` is booked late and placed at `origin = 25 ms`, leaving `stream.late = Some(15 ms)`. Once device time passes `origin` (`now = 26 ms >= 25 ms` — the normal hardware case when UHD returns `LATE_COMMAND`), `carry_result(RxRecv::LateCommand)` runs:
  1. rx.rs:682 calls `self.tell_late(false, true)` *before* matching `result`. Because `now >= stream.clock.origin` and the plan still holds the segment, `tell_late` takes `stream.late` and emits `LATE_COMMAND { requested: 15 ms, applied: Some(25 ms) }`.
  2. rx.rs:767-769 then finds `past_bound == Some(bound)`, emits `LATE_COMMAND { requested: 25 ms, applied: None }`, and calls `self.tell_late(true, false)`, which is now a no-op because `stream.late` was already consumed at line 682.
  3. The same falsehood also fires even when `now < origin` at `RxRecv::LateCommand`: if `past_bound` is `None` and the restart fails (`None` or `Some(Err(..))` at rx.rs:785-790), `tell_late(true, false)` is never called, so `finish_locked` (rx.rs:435) or the next `Timeout` once `now >= origin` (line 682) emits `LATE_COMMAND { requested: 15 ms, applied: Some(origin) }`. Likewise when `RxRecv::LateCommand` hits a pending `Stop` cut (`rx_stop_late`, rx.rs:708-712).
  4. `rm_25_a_missed_start_past_its_bound_tells_the_late_start_before_it_ends` (rx.rs:5571-5583) only passed because it advanced `time` to 20 ms (`< origin`).
- **Location:** rx.rs:682, rx.rs:708-712, rx.rs:766-791
- **Severity:** major
- **Status:** VERIFIED
- **Smallest fix:** Skip `self.tell_late(begun, true)` at line 682 when `matches!(&result, RxRecv::LateCommand)`. Inside the `RxRecv::LateCommand` paths, call `self.tell_late(true, false)` whenever nothing restarts (`rx_stop_late`, `lattice` error, `past_bound`, and `!matches!(result, Some(Ok(())))` after line 785), and `self.tell_late(false, true)` only when `matches!(result, Some(Ok(())))`. Extend `rm_25_a_missed_start_past_its_bound_tells_the_late_start_before_it_ends` to run at `now >= origin` as well, and add a refused-restart case with `stream.late = Some(..)`.

---

#### 2. UHD Replay `ReplayRx` emits `LATE_COMMAND` after a device loss (`reread`) and claims `applied: origin` for a late-booked segment that never started (`record`)
- **Failure scenarios:**
  - **2a (post-loss `LATE_COMMAND`):** A receive Replay segment misses its start and enters `reread`. Inside `self.reissue(...)` (replay/rx.rs:689), another owner has already published a loss (`core.is_lost() == true`, so `call.record_local` returns `Err(DeviceError::lost_before_call())`) or a device call fails with `lost: true`. `reissue` returns `Err(error)`, yet lines 691–692 ignore `broken.is_err()` and emit `LATE_COMMAND` (reading `core.now()`) after the loss, violating UR-17 (design/18-uhd-radio.md:429). If port 0 was issued and port 1 lost, it even emits `applied: Some(t1)` before returning `Err(loss)` to `State::Lost`.
  - **2b (false `applied: Some(origin)` on an unstarted late `start_rx`):** A timed `start_rx(at = asked, samples = 2000)` is booked late at `origin` (`seg.late = Some(asked)`). Either `begin()` finishes at `now >= origin` (replay/rx.rs:433) and never even issues `rx_start_local`, or all ports miss `origin` and `reissue` issues nothing (`i1 >= samples || past`, leaving the missed-start `LATE_COMMAND` with `applied: None`). At replay/rx.rs:566-571, `record()` already emitted `LATE_COMMAND { requested: asked, applied: Some(origin) }` unconditionally once `now >= seg.origin || past`.
- **Location:** replay/rx.rs:689-693, replay/rx.rs:566-571
- **Severity:** major
- **Status:** VERIFIED
- **Smallest fix:**
  - For 2a: propagate the loss before emitting: `let broken = self.reissue(call, seg, empty, i1, now, past, &mut issued)?;` (and guard with `if !core.is_lost()`).
  - For 2b: defer `seg.late` until a port is confirmed `Recording`/`Settled` with `g > s` (or `reissue` sets `issued = true`), and emit `applied: None` if the segment reaches `has_never()` / settles with nothing recorded.

---

#### 3. `uhd-tx` can emit `TX_UNDERFLOW { outcome: "resumes" }` without `resumes_at` when a delayed report arrives after `end_clock()`
- **Failure scenario:**
  1. A repeat's timeline expires (`timeline_expired`, tx.rs:1242-1244), pausing the repeat and storing `entry.resumes_at = Some(at)` in `self.unacked` without emitting `TX_UNDERFLOW` yet (streamer does not need reopen).
  2. Before the device's `Underflow` report arrives, `end_clock()` runs (tx.rs:1765-1774), setting `self.clock = None` while keeping `self.unacked` (the same delayed-report window exercised by `ur_28_delayed_time_error_uses_its_original_clock` at tx.rs:4937).
  3. The delayed `Underflow` report reaches `Tx::report` (tx.rs:1866-1881). `dropped` is `Dropped::Nothing` and `resumes_at` is `Some(at)`.
  4. Line 1875 chooses `outcome = TxUnderflowOutcome::Resumes` from the raw `Option<i64>`, then line 1880 calls `self.underflow(...)`, where `self.point(Some(at))` (tx.rs:1216-1218) returns `None` because `self.clock` is `None`.
  5. Result: `{"cause": "starved", "outcome": "resumes"}` with no `resumes_at` field — violating RM-11 (design/07-radio-model.md:151: "`resumes` exactly where `resumes_at` is present") and `schemas/radio/tx_underflow_payload.v1.json`, and falsely stating the ended repeat resumes.
- **Location:** tx.rs:1868-1881, tx.rs:1437-1440
- **Severity:** major
- **Status:** VERIFIED
- **Smallest fix:** Convert `let resumes_at = self.point(resumes_at);` before computing `outcome` (and pass `Option<TimePoint>` into `underflow`), so `self.clock == None` produces `resumes_at: None` and `outcome: TxUnderflowOutcome::Unknown`.

---

#### 4. `uhd-tx` `dispatch_start` fabricates `late_by_ns = 5_000_000` (`DEVICE_LEAD_NS`) when lateness cannot be computed
- **Failure scenario:** In `dispatch_start` (tx.rs:1615-1623), when the decision sample's index or root tick overflows `i64` (`now.is_none()` — the exact path exercised by `ur_21_dispatch_start_refuses_a_burst_whose_dispatch_bound_leaves_the_clock` and `ur_21_a_dispatch_bound_that_leaves_the_clock_keeps_drop_and_plan_violation_outcomes` in i153.rs:194-270), `tx.rs` constructs `fallback = Duration::new(ClockDomainId::HOST_MONOTONIC, DEVICE_LEAD_NS)`. That stand-in value is emitted as `"late_by_ns": 5000000` on `TIME_ERROR` (`refused`, `drop`, or `plan_violation`), violating RM-11 (design/07-radio-model.md:152: "It is absent when nothing was measured or computed ... no stand-in value is written").
- **Location:** tx.rs:1615-1623, tx.rs:1524-1535
- **Severity:** major
- **Status:** VERIFIED
- **Smallest fix:** Let `time_error` / `time_error_at` / `refuse` accept `Option<Duration>` (or pass `None` directly on the `now.is_none()` branch instead of fabricating `fallback`), and assert `errors[0].payload.get("late_by_ns").is_none()` in i153.rs.

---

#### 5. Python `_When.before` does not refresh `self.clocks`, allowing a backwards `TX_UNDERFLOW` interval across domains
- **Failure scenario:** A `radio.TX_UNDERFLOW` with `outcome == "resumes"` arrives where `event["time"]` is on an already-known clock (e.g., primary root) and `resumes_at` is on a newly registered `SampleClock` not yet in `when.clocks` (with `when.refresh` still set).
  1. session.py:258 calls `when.seconds(event["time"])`, which resolves without calling `self.refresh()`.
  2. Line 263 calls `when.before(resumes, event["time"])` (session.py:196-201): domains differ, `_root_ticks(resumes, ...)` returns `None` without calling `self.refresh()`, so `passed` is `False`.
  3. Lines 265/268 then call `when.seconds(resumes)`, which *does* call `self.refresh()`, formats `resumes` as e.g. `0.001000 s` against `at = 0.002000 s`, and prints `"from 0.002000 s to 0.001000 s"`.
- **Location:** session.py:196-209
- **Severity:** minor
- **Status:** VERIFIED
- **Smallest fix:** Factor `_ticks(self, point: dict) -> Optional[Fraction]` (with the one-shot `self.refresh` fallback) and call it from both `before` and `seconds`.

---

#### 6. Python `_event_warnings` coalesces `LATE_COMMAND` events that started and did not start for the same `requested` instant
- **Failure scenario:** On `uhd-rx`, `stream.start` stays `clock.origin` across repeated missed-start retries (rx.rs:766). If a receive stream misses its origin, restarts (`LATE_COMMAND { requested: origin, applied: T1 }`), and misses the restart too with the second attempt past bound or refused (`LATE_COMMAND { requested: origin }` without `applied`), both share the grouping key `str(requested)` at session.py:289. The second event is merged into the first warning (`"started at <T1>: ask further ahead; 2 times..."`), hiding that it did not start.
- **Location:** session.py:285-289
- **Severity:** minor
- **Status:** VERIFIED
- **Smallest fix:** Key the `radio.LATE_COMMAND` group by `(str(requested), applied is not None)`.

---

#### 7. `rm_44_a_refused_restart_is_the_segment_s_last` uses `.iter().all(...)` without asserting a `LATE_COMMAND` was emitted
- **Failure scenario:** If `rx.rs:785` stopped emitting `LATE_COMMAND` on a refused restart, `rig.of_kind(kinds::LATE_COMMAND)` would be empty: starts_tests.rs:1157 (`iter().all(...)`) would pass vacuously and line 1161 (`0 == 0`) would pass too. (It still kills `VR-A14` because 1 event is currently emitted, so this is a coverage gap rather than a dead mutation test.)
- **Location:** starts_tests.rs:1157-1161
- **Severity:** minor
- **Status:** VERIFIED
- **Smallest fix:** Assert `let late = rig.of_kind(kinds::LATE_COMMAND); assert_eq!(late.len(), 1, "{case}: {late:?}"); assert!(late[0].payload.get("applied").is_none(), "{case}: the restart was refused");`.

---

#### 8. Minor spec/code mismatches in `design/18-uhd-radio.md` and `rx.rs`
- **Failure scenarios:**
  1. design/18-uhd-radio.md:1428 Changes table cites `UR-28c`, whereas the modified rule is `UR-28d` (design/18-uhd-radio.md:638).
  2. UR-22 (design/18-uhd-radio.md:477, 484) and UR-28d (638) still describe `TX_UNDERFLOW` without mentioning `outcome: ended` and UR-22's missed-resume `TIME_ERROR { send_asap }` without mentioning `starts_at` (both are stated normatively in RM-11).
  3. In rx.rs:748-754, if `lattice(...)` overflows while computing `restart`, `uhd-rx` calls `refuse_restart` and returns without emitting `LATE_COMMAND { requested: origin }` (no `applied`), slightly disagreeing with UR-17 (design/18-uhd-radio.md:414).
- **Location:** design/18-uhd-radio.md:1428, design/18-uhd-radio.md:477, 484, 638; rx.rs:748-754
- **Severity:** minor
- **Status:** VERIFIED
- **Smallest fix:** Correct `UR-28c` to `UR-28d` on line 1428, note `outcome: ended` / `starts_at` in UR-22 and UR-28d, and emit `self.late_command(stream.start, None, ...)` + `self.tell_late(true, false)` before `self.refuse_restart` on the `lattice` `Err` branch in `rx.rs:750-753`.

---

### Checks that came back clean
- **Lock holding and stream targeting for `LATE_COMMAND`:** In `rx.rs:776-785`, `rx_chain[self.k]` is dropped before `self.late_command(...)` and both `rx.rs` and `replay/rx.rs` emit on `Dir::Rx, self.k`.
- **`radio.rf_envelope`:** Both readers (`RfEnvelopeCheck::check` in ezsdr-radio/src/lib.rs:391 and `check_rf_envelope` in ezsdr-radio-uhd/src/provider/mod.rs:295) go through `RfEnvelope::read`, rejecting a JSON array for the section or any `allowed_bands` element.
- **Server frames & Python frame readers:** `Response::Read {}` has no `size`; `Waited.{index,event}`, `Ran.{manifest,path}`, `SpecRan.path`, `Finished.path` all skip `None`; `Request::Hello` with non-empty body is refused with `ErrorKind::Protocol` and exits; all `usize` counts/indexes carry `#[schemars(with = "u64")]` / `Option<u64>` and no `"format": "uint"` remains in `schemas/server/`; `connected.envelopes` is intentionally open (`additionalProperties: true`) with schema description noting `schemas/radio/envelope`; all Python readers of `wait_for`, `run_child`, `run`, `finish`, and `read` tolerate omitted optional members.
- **Simulator schemas:** Bounds in `schemas/sim/{channel,fault_entry,seed,radios}.v1.json` match the Rust readers (`gain_db`, `delay_ns`, `phase_deg`, `noise_dbfs_at_0db_gain`, `at_ns`, `seed`, `MODEL_PATTERN`, `VERSION_PATTERN` + `not: const "-"`, `points.minItems: 1`), and `check_sim_schemas` exempts only `sim.radios` from post-freeze shape lock per OV-12.
- **MockRadio & Replay TX:** `MockRadio` `TIME_ERROR` (`unclosed_burst`, `send_asap` `starts_at`, `drop`, `plan_violation`, `refused`) and `LATE_COMMAND` (`start` early refusal `applied: None`, `rx_begin` `applied: Some(origin)` gated by `!lost`) match RM-11; `ReplayTx` `LateRadiated` omits `late_by_ns` when tickless or negative and `TX_UNDERFLOW` always sets `outcome: Ended` (`ReplayTx` never resumes).

### Verdict
**FAIL** (4 major, 4 minor findings).

### What I did not check
- No builds, unit tests, schema-freeze tests, `rules.py`, or mutation runs were executed (read-only review).
- Did not independently verify byte-for-byte regeneration of all 20 JSON schemas via `schemars` or uniqueness of every mutation anchor in `plan/maintenance/tools/mutations.json` against the full tree beyond manual inspection of the changed/added rows.
- Did not audit the unchanged Kernel schemas (`schemas/*.v1.json`) or unrelated bench/hardware tests.
