# Neon's reviews of the repairs from the port trial (2026-12-30)

## First review

### Failure scenarios and code checks

#### Repair 1 — `Rx.next_at` counting back before the current clock's origin ([session.py])

1. **Fractional sample rate with `start` before `origin` (negative `first`)**:
   - *Scenario*: Stream runs at a fractional `root_ticks_per_tick` (e.g. `1000/3` for 3 MS/s on a 1 GHz root), stops, restarts at a later `origin > start["ticks"]`, and `next_at(start, period)` counts backwards past `origin`.
   - *Check*: **Holds.** By RM-25 every SampleClock of one ratio starts on a multiple of `per.numerator`, so `origin_1 - origin_0` is an exact integer multiple of `per` and the extended grid `{origin + k * per : k ∈ Z}` matches the old clock's grid. Even for arbitrary off-lattice origins, exhaustive checks across `(num, den) ∈ {(1000,3), (1000,7), (100,1), (625,3), (3,2), (1,1), (1,2), (2,3)}` and `origin > start` verified `ceil((result - origin)/per) == index`, `(index - first) % period == 0`, and `result >= now + ahead`. However, the mocked fractional-rate test sets `origin = 200` with `start = 100`, giving `first = 0` rather than a negative `first` (Finding 6).
2. **A clock that ended (stopped stream / finished finite segment)**:
   - *Scenario*: `rx.stop()` (or a finite `start(samples=...)` ending) sets `clock["ended_at"]` on `clocks[-1]`; caller calls `next_at`.
   - *Check*: **Holds.** `clocks = self._sample_clocks(status["sample_clocks"])` takes `clocks[-1]`; `clock["ended_at"] is not None` raises `Error` with `"is stopped"`.
3. **`start` on another domain or as a plain dict**:
   - *Scenario*: `start` is a plain dict `{"domain": root, "ticks": 100}` or on a SampleClock domain.
   - *Check*: **Holds.** Plain dict on `_root` works; another domain fails `start.get("domain") != self._session._root` with `Error`.
4. **Tests without the repair**:
   - *Check*: Both `test_ea_16_next_at_counts_samples_at_a_fractional_rate` and `test_ea_16_next_at_finds_the_waveform_s_start_again` fail if `or origin > start["ticks"]` is restored (`PRT-1`).

#### Repair 2 — Default capture timeout counting from `at` when still ahead ([session.py])

5. **`at` on another domain (e.g. a SampleClock `Piece.start + 5.0`)**:
   - *Scenario*: Caller passes a SampleClock `Instant` or dict as `at`.
   - *Check*: **Holds (as specified).** `at["domain"] == self._session._root` is false, so `ahead = 0`. EA-17, EA-17h, and `Rx.result`'s docstring explicitly specify that `at` on another domain adds 0 and requires an explicit `timeout`.
6. **`at` as a plain dict mutated between `request()` and `result()`/`pieces()`**:
   - *Scenario*: Caller passes a plain dict (or mutable `Instant`) `t` to `h = rx.request(n, at=t)`, then mutates `t["ticks"]` before calling `rx.result(h)` or `rx.pieces(h)`.
   - *Check*: **Fails.** `_request` stores `action["at"]` uncopied in `CaptureRequest._at`, so mutating `t` alters `_timeout`'s `ahead` (shortening the deadline and cancelling `h`, or raising `KeyError`/`TypeError`) and `_late_ms` (Finding 3).
7. **Receive Replay radio (EA-17h) with both `owed` and `at` on primary root**:
   - *Scenario*: A `start(samples=...)` is booked (`owed` set) and a capture request has `at` on the primary root.
   - *Check*: **Partially flawed.** `_timeout` calls `self._session.now` twice (lines 1373 and 1382), issuing two `status` RPCs and measuring `ahead` and `(owed - now)` against two different instants on a device-paced Session (Finding 4).
8. **Several requests queued (in order / out of order / behind a long capture)**:
   - *Scenario*: `h1 = rx.request(n1, at=t1)`, `h2 = rx.request(n2, at=t2)` (or `at=None`).
   - *Check*: **Holds for in-order waiting.** `_timeout` asks `self._session.now` fresh at `result(h2)` time, and `_await` keeps the first wait's `horizon` (`until`) across foreign `CAPTURE_WRITTEN` events. Out-of-order waiting on `h2` behind an earlier long/late `h1` only counts `h2`'s own `at` (consistent with `Rx.result`'s docstring, which scopes the default to `handle`'s own `at` and booked Replay starts).
9. **Fractional rates in `_timeout`**:
   - *Scenario*: Fractional `sample_rate` or `root_rate`.
   - *Check*: **Holds.** `ahead` is computed in `Fraction`; float conversion introduces at most ~1 ULP relative rounding against a 1 s margin, and `ReceiveReplayTimeouts` expects a `float` return value.
10. **Tests without the repair & spec text**:
    - *Check*: `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead` fails without `PRT-2`/`PRT-3`; `test_ea_17h_the_default_timeout_counts_what_is_booked` fails without `PRT-4`/`PRT-5`/`PRT-6`. However, [design/16-easy-api.md] (`*Checked by*`), [design/16-easy-api.md] (`*Test:*`), and the Tests table row at [design/16-easy-api.md] were not updated (Finding 5).

#### Repair 3 — Dropped `Session` ending its server via `weakref.finalize` ([session.py], [session.py], [session.py])

11. **A `close()` that raises (`OSError` from `stdin.close()`, or `KeyboardInterrupt` during `_wait()`)**:
    - *Scenario A*: `self._connection.close()` waits for the server and then propagates a non-`BrokenPipeError` `OSError` (as documented in [_client.py]).
    - *Scenario B*: `finish` returns the Manifest (setting `self.manifest`), then `self._connection.close()` raises `KeyboardInterrupt` during the 30 s `_wait()`, and the caller calls `sdr.close()` again to finish waiting.
    - *Check*: **Fails in both scenarios.** In `Session._end`, `self._finalizer.detach()` sits after an unguarded `self._connection.close()` inside `if self.manifest is None:`. Scenario A skips `detach()` (leaving `_finalizer` alive to call `close()` again on GC/atexit), skips reading `manifest.json` on an abandoned session, and skips closing warnings. Scenario B leaves `_finalizer` alive and the server unwaited, and because `self.manifest` was already set on line 2663, a second `sdr.close()` skips `if self.manifest is None:` entirely—never reaping the server, never detaching `_finalizer`, and losing all closing warnings (Finding 1).
12. **An interrupted call (`KeyboardInterrupt`) during `connect()` or before drop**:
    - *Scenario A*: A call on `sdr` is interrupted (`_abandon()` closes both pipes) and `sdr` is later dropped without `close()`.
      - *Check*: **Holds.** `_close_quietly` skips already-closed `stdin`, calls `_wait()` to reap the child, and closes `stdout`.
    - *Scenario B*: `connect()` fails during post-connect `_advance_to` or promoted `CoercionWarning`, enters `except BaseException: session._finalizer()`, and a second `KeyboardInterrupt` hits during `_wait()`, or `connect()` runs during interpreter shutdown (`weakref.finalize._shutdown == True`).
      - *Check*: **Fails.** `weakref.finalize.__call__` detaches itself *before* calling `_close_quietly` (so a second interrupt leaves the finalizer dead and the server unwaited on collection/exit) and is a silent no-op once `_shutdown` is set (Finding 2).
13. **Interpreter exit (`atexit`)**:
    - *Scenario*: A `Session` stays referenced in module globals until process exit without `close()`.
    - *Check*: **Holds functionally, undocumented in texts.** `weakref.finalize` defaults to `atexit=True`, so `_close_quietly` runs before module teardown, closes `stdin`, waits up to 30 s (`kill` after 30 s), and writes the Manifest as `client_disconnect` with no closing warnings. Neither `Session`'s docstring nor `design/16-easy-api.md` mentions `atexit` or the 30 s wait/kill on collection, and `Session`'s docstring omits that collection disconnects without `finish` or closing warnings (Finding 5).
14. **`fork()` with an open `Session`**:
    - *Scenario*: Parent opens `sdr`, forks a child.
    - *Check*: If the child drops `sdr` or exits, `_close_quietly` closes only the child's copy of the FDs and `subprocess.Popen._try_wait` turns `ChildProcessError` into `returncode = 0` without killing the parent's server. If the child stays alive while the parent drops `sdr`, the child keeps the server's `stdin` open, so parent GC/`atexit` blocks 30 s and `SIGKILL`s the server without a Manifest (already documented as KL-43 in `design/16-easy-api.md`).
15. **Threads**:
    - *Scenario*: Main thread drops `sdr` (in a reference cycle); cyclic GC runs `_close_quietly` on a background thread.
    - *Check*: **Holds.** `sdr` is unreachable so no concurrent `Session` call exists; `Popen._wait` releases the GIL while sleeping, though that thread can block up to 30 s if the server hangs. (`Session` is documented as single-threaded.)
16. **Tests without the repair**:
    - *Check*: `test_ea_16_a_dropped_session_ends_with_its_manifest` fails without `PRT-7` and `PRT-8`. However, the spec cites it for "nothing is raised or warned", which the test does not actually verify—removing `_close_quietly` (passing `connection.close` directly) or emitting a warning on collection would still pass the test (Finding 6).

---

### Findings

1. **`{severity: major}`** — [python/ezsdr/session.py:2658-2680]
   - **Scenario:** `Session.close()` / `__exit__` when `self._connection.close()` raises:
     1. `self._process.stdin.close()` raises a non-`BrokenPipeError` `OSError` (e.g. `EIO`), which `Connection.close()` explicitly re-raises *after* `_wait()` ([_client.py:153-164]); or
     2. `finish` succeeds and assigns `self.manifest` at line 2663, then `self._connection.close()` raises `KeyboardInterrupt` during its 30 s `_wait()`, and the caller calls `sdr.close()` again to reap the server.
   - **Evidence:** In `Session._end` ([session.py:2658-2680]):
     - Line 2668 calls `self._connection.close()` unguarded before `self._finalizer.detach()` at line 2669 (unlike `RunResult.close()` at [session.py:1750-1752], which calls `_close_quietly(self._connection)` before `detach()`). On `OSError`, `detach()` is skipped even though `_wait()` already reaped the server, leaving `_finalizer` alive to call `connection.close()` a second time on GC/`atexit`; on an abandoned session `manifest.json` is never read and `OSError` escapes `close()` contrary to `Session.close()`'s docstring.
     - On `KeyboardInterrupt` during `_wait()` after `finish` succeeded, `self.manifest` is already non-`None` (set at line 2663), so a subsequent `sdr.close()` skips the entire `if self.manifest is None:` block: it never waits for the server, never detaches `_finalizer`, and never queues `self._closing_warnings(self.manifest)`.
   - **Concrete fix:** Add `self._closing_told = False` in `Session.__init__`, use `_close_quietly(self._connection)` before `self._finalizer.detach()`, and allow a retry of `close()` to finish waiting and queue closing warnings even if `self.manifest` is already populated:
     ```python
     failed: Optional[ProtocolError] = None
     if not self._closed:
         try:
             if not self._connection.abandoned:
                 result, _ = self._call({"op": "finish"})
                 self.__dict__.update(manifest=result["manifest"], manifest_path=result.get("path"))
         except ProtocolError as error:
             failed = error
         finally:
             self._closed = True
             if self._finalizer.alive:
                 _close_quietly(self._connection)
                 self._finalizer.detach()
     elif self._finalizer.alive:
         _close_quietly(self._connection)
         self._finalizer.detach()
     if self.manifest is None:
         written = os.path.join(self.dir, "manifest.json")
         try:
             with open(written, encoding="utf-8") as file:
                 self.__dict__.update(manifest=json.load(file), manifest_path=written)
         except (OSError, ValueError):
             if failed is not None:
                 raise failed from None
     if self.manifest is not None and not self._closing_told:
         self._closing_told = True
         self._queue.extend(self._closing_warnings(self.manifest))
     ```
     Add unit tests for both an `OSError` from `connection.close()` and a `KeyboardInterrupt` during `_wait()` after `finish` followed by a second `sdr.close()` (matching `test_run.py:203-210`).

2. **`{severity: minor}`** — [python/ezsdr/session.py:2956]
   - **Scenario:** `connect()` fails after `Session(...)` is constructed (e.g. `_advance_to` interrupted or promoted `CoercionWarning`), and either a second `KeyboardInterrupt` arrives while waiting for the server in `except BaseException:`, or `connect()` runs during interpreter shutdown (`weakref.finalize._shutdown == True`).
   - **Evidence:** `weakref.finalize.__call__` removes itself from `_registry` *before* calling `_close_quietly(connection)` and skips calling it entirely when `_shutdown` is true. A second `KeyboardInterrupt` during `_wait()` therefore leaves `session._finalizer` dead (never retried on collection/`atexit`), and a shutdown-time failure leaks the server without closing `connection`.
   - **Concrete fix:** Replace `session._finalizer()` at [session.py:2956] with:
     ```python
     _close_quietly(connection)
     session._finalizer.detach()
     ```
     and update `TL28`'s `old` anchor in [plan/maintenance/tools/mutations.json] to match.

3. **`{severity: minor}`** — [python/ezsdr/session.py:2171-2185]
   - **Scenario:** Caller passes a plain dict (or mutable `Instant`) `t = {"domain": root, "ticks": now + 5_000_000_000}` to `h = sdr.rx.request(n, at=t)`, mutates `t["ticks"] = 0` (or alters/removes `"ticks"`/`"domain"`) before calling `sdr.rx.result(h)` or `sdr.rx.pieces(h)`.
   - **Evidence:** `_request` stores `action["at"]` directly on `CaptureRequest._at` without copying, unlike `Session.aligned` ([session.py:2373]) which uses `copy.deepcopy(at)` and `test_easy_api.py:3360` (`# What a caller does to an instant it was given changes no timeout`). Mutating `t` now silently shortens `_timeout`'s `ahead` (causing premature `CaptureTimeout` and cancel) or raises `KeyError`/`TypeError`, in addition to corrupting `_late_ms`.
   - **Concrete fix:** Snapshot `at` in `_request` (e.g. `at = copy.deepcopy(at)` after `_is_instant(at)` when `at is not None`).

4. **`{severity: minor}`** — [python/ezsdr/session.py:1372-1383]
   - **Scenario:** Calling `result(h)` / `pieces(h)` / `capture(n, at=...)` with default `timeout=None` on a receive Replay radio when both a `start(samples=...)` booking (`owed`) exists and `at` is on the primary root.
   - **Evidence:** `_timeout` calls `self._session.now` at line 1373 (one `status` RPC) and calls `self._session.now` again at line 1382 (a second `status` RPC), causing an unnecessary round-trip and measuring `ahead` and `(owed - now)` against two different instants on a device-paced Session.
   - **Concrete fix:** Read `now: Optional[Fraction] = None` at most once and reuse it in both branches (updating `PRT-4`'s `old` anchor in [mutations.json] accordingly).

5. **`{severity: minor}`** — [design/16-easy-api.md:139], [design/16-easy-api.md:254], [design/16-easy-api.md:278], [design/16-easy-api.md:381], [python/ezsdr/session.py:1816], [python/ezsdr/session.py:2837]
   - **Scenario:** Reading the spec, docstrings, or comments to understand exact behaviour and test coverage of the three repairs.
   - **Evidence:**
     - `Session` docstring ([session.py:1816]) says only `"A Session that is dropped without close ends when it is collected"`—it omits that collection (and interpreter exit via `atexit`) disconnects without `finish` (`Stopped { client_disconnect }`), waits up to 30 s (`kill` after 30 s), and emits no closing warnings. [design/16-easy-api.md:139] likewise omits the 30 s wait/`kill` and interpreter-exit (`atexit`) behaviour (which `RunResult` at line 158 states).
     - [design/16-easy-api.md:254] (`*Checked by*`) still writes `the default timeout n / rate + 1 is test_ea_17_the_default_timeout_is_still_n_over_rate_plus_one's`, omitting `+ ahead` and `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead`; [design/16-easy-api.md:278] (`EA-17h` `*Test:*`) also omits `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead`, and the Tests table row for `test_ea_17h_the_default_timeout_counts_what_is_booked` ([design/16-easy-api.md:381]) omits the new `at` cases (`1.17`, `1.13`, `1.13`).
     - [session.py:2837] still carries the stale shortcut comment `it ends when the lost Connection is collected`, whereas [_client.py:93] was updated in this diff to note that `Popen` keeps the lost one until process exit.
   - **Concrete fix:** Update `Session`'s docstring and `design/16-easy-api.md:139` to state disconnect/30 s kill/no closing warnings/interpreter exit; add `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead` and the new `ReceiveReplayTimeouts` cases to `design/16-easy-api.md:254,278,381`; update the stale shortcut comment at `session.py:2837` to match `_client.py:93`.

6. **`{severity: minor}`** — [python/tests/test_easy_api.py:1355-1366], [python/tests/test_easy_api.py:1380], [python/tests/test_easy_api.py:2898-2901]
   - **Scenario:** Regression coverage of the three repairs.
   - **Evidence:**
     - `design/16-easy-api.md:139` cites `test_ea_16_a_dropped_session_ends_with_its_manifest` for `"nothing is raised or warned"`, but the test does not capture warnings (`warnings.catch_warnings(record=True)`) and does not test a raising `connection.close()` (e.g. `OSError`) during GC—so passing `connection.close` directly instead of `_close_quietly` or emitting a `ResourceWarning`/pending warning would still pass this test.
     - In `test_ea_16_next_at_counts_samples_at_a_fractional_rate` ([test_easy_api.py:2900-2901]), `clock["origin"]["ticks"] = 200` with `start = 100` and `per = 1000/3` yields `first = math.ceil(-100 / (1000/3)) = 0`, so the mocked fractional-rate test never exercises a negative `first` (counting multiple samples back before `origin`).
     - The comment at [test_easy_api.py:1380] states the restarted SampleClock begins `"at a tick between two samples of the old one"`, whereas RM-25 snaps the new clock's origin onto the same sample lattice (only the `sleep`/`start()` call fell between two samples).
   - **Concrete fix:** Wrap `del sdr; gc.collect()` in `warnings.catch_warnings(record=True)` (with `simplefilter("always")`) asserting no warnings, and add a mocked test verifying `connection.close` raising `OSError` is suppressed on drop; in `test_ea_16_next_at_counts_samples_at_a_fractional_rate`, also check an `origin` further ahead (e.g. `origin = 2000`, `first = -5`, expecting `50_010_333`); clarify the comment at line 1380.

---

**Verdict: FAIL**

*Skipped/not checked:* Did not execute the real `ezsdr-server` integration tests (only mocked `test_cancel.py` / `DurationRequests` / `ReceiveReplayTimeouts`, mutation anchor checks, and arithmetic verification were run, read-only); risk is that any server-side timing interaction in `test_ea_16_a_dropped_session_ends_with_its_manifest` or `test_ea_16_next_at_finds_the_waveform_s_start_again` was verified by code inspection rather than live execution.

## Second review

### (a) Status of `first-review.md` findings (1–6)

1. **Finding 1 (`major`, `Session._end` on `OSError` / interrupted `_wait()`) — Repaired.**
   [session.py] now calls `_close_quietly(self._connection)` before `self._finalizer.detach()`, and handles a retry after an interrupted `_wait()` in `elif self._finalizer.alive:` (waiting, detaching, and queuing `_closing_warnings(self.manifest)`). Covered by `test_ea_16_a_close_whose_wait_was_interrupted_is_finished_by_the_next` ([test_easy_api.py]) and mutation rows `PRT-13`, `PRT-15`.
2. **Finding 2 (`minor`, `connect()` cleanup via `session._finalizer()`) — Repaired.**
   [session.py] now calls `_close_quietly(connection)` followed by `session._finalizer.detach()`; `TL28` in [mutations.json] matches, and `test_ea_16c_a_coercion_is_warned_by_set_start_repeat_and_connect` ([test_telling.py]) asserts `close.call_count == 1` while the exception traceback still holds `session`.
3. **Finding 3 (`minor`, mutating `at` after `request()`) — Repaired.**
   [session.py] snapshots `at` with `copy.deepcopy(...)`, covered by `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead` ([test_cancel.py]) and `PRT-14`.
4. **Finding 4 (`minor`, double `self._session.now` in `Output._timeout`) — Repaired.**
   [session.py] reads `self._session.now` at most once and reuses it for both `ahead` and `(owed - now)`.
5. **Finding 5 (`minor`, spec/docstring/comment alignment) — Partially repaired.**
   `Session`'s docstring ([session.py]), [16-easy-api.md], [16-easy-api.md], and the shortcut comment at [session.py] were updated. [16-easy-api.md] and [16-easy-api.md] were not updated (carried as Finding 9 below).
6. **Finding 6 (`minor`, regression test coverage) — Mostly repaired.**
   Negative `first` (`origin = 2_000` -> `50_010_333`) was added to `test_ea_16_next_at_counts_samples_at_a_fractional_rate` ([test_easy_api.py]), the comment at [test_easy_api.py] was fixed, and `test_ea_16_a_dropped_session_ends_with_its_manifest` ([test_easy_api.py]) now captures warnings during `del sdr; gc.collect()`. Only minor test-assertion gaps remain (carried as Finding 10 below).

---

### (b) & (c) Findings

#### 1. `{severity: major}` — [python/ezsdr/session.py:1718-1729], [python/ezsdr/session.py:2872], [python/ezsdr/session.py:2966]
- **Scenario:** A user sets `EZSDR_PROFILE=/path/to/x310.json` (the documented hardware workflow in [README.md] and [python/examples/README.md]) and calls `sdr = ezsdr.connect(rx={0: 0})` (`profile=None`). The server loads `EZSDR_PROFILE` and `sdr._bindings` records `selector.args`. Without closing `sdr` (or after Ctrl-C abandoned `sdr`), the user calls `ezsdr.connect(rx={0: 0})` or `ezsdr.run(spec, duration=1)` with `profile=None`.
- **Evidence:** `_refuse_held(profile)` computes `wanted = _device_args(profile.get("bindings")) if isinstance(profile, Mapping) else set()`. When `profile` is `None`, `wanted` is empty, so `_refuse_held` returns immediately without inspecting `_OPEN`: a second server spawns, reads `EZSDR_PROFILE`, opens the USRP held by `sdr`, and triggers `DEVICE_LOST` (KL-56); for an abandoned `sdr`, it also skips waiting for the old server to exit before spawning the new one.
- **Concrete fix:** In `_refuse_held(profile)`, when `profile is None` and `os.environ.get("EZSDR_PROFILE")` is non-empty, load that file under `with suppress(OSError, ValueError):` (so missing/remote/malformed files still fall through to the server) before extracting `_device_args`. Add a test covering `profile=None` with `EZSDR_PROFILE` for both an open Session and an interrupted Session.

#### 2. `{severity: major}` — [MIGRATING_FROM_V3.md:121], [MIGRATING_FROM_V3.md:105]
- **Scenario:** A v3 user migrates a multi-USRP setup wired to a common 10 MHz and PPS distributor (e.g. OctoClock-G), or configures two USRPs with `["gpsdo", "gpsdo"]`, or groups channels from USRP 0 and USRP 1 into one stream (`rx={"RX": [0, 1]}`).
- **Evidence:**
  - Line 121 under **"On a common 10 MHz and PPS"** prescribes `"clock_source": ["internal", "external"] and time_source alike`. That setting is only for a **daisy chain** (USRP 0's REF/PPS OUT feeding USRP 1). On an external distributor, USRP 0 must also be `"external"` (`["external", "external"]`); setting USRP 0 to `"internal"` disconnects USRP 0 from the distributor, causing either connect failure (`UR-7d`) or silent clock drift (`KL-50`: *"A device whose 10 MHz comes from a different reference than device 0's (a wiring mistake) is not detected… and it then drifts away"*).
  - Line 105 states `clock_source`, `time_source` are `one entry per USRP: internal, external or gpsdo` without stating `UR-5c` ([18-uhd-radio.md]): every USRP after device 0 **must** be `"external"` for both sources.
  - Line 121 states `"Every stream of all of them then starts on one instant"` without two rules a v3 multi-USRP user will hit: (a) `RM-39` ([07-radio-model.md]): one stream cannot hold channels from two USRPs (each USRP needs its own stream, and each receive stream its own recorder and link); (b) `KL-50` ([KNOWN_LIMITATIONS.md]): in the daisy chain that `["internal", "external"]` configures, inter-device sample offset was −10 to +3 ticks (5 ns/tick) and varies across connects (0 ticks required a distributor with equal cables).
- **Concrete fix:** In line 105, add that every USRP after the first must be `"external"` for both `clock_source` and `time_source` (`UR-5c`). In line 121, distinguish a distributor (`["external", "external"]`) from a daisy chain from USRP 0 (`["internal", "external"]`), state that a stream's channels must all be on one USRP (`RM-39`, with one recorder and link per receive stream), and cite `KL-50` for inter-device sample offset.

#### 3. `{severity: minor}` — [python/ezsdr/session.py:2651-2662]
- **Scenario:** One Python process holds an open hardware Session `sdr_hw = ezsdr.connect(hw_profile)` and a simulation Session `sdr_sim = ezsdr.connect()`, then calls `sdr_sim.run(spec, profile=hw_profile, duration=1)`.
- **Evidence:** In [crates/ezsdr-server/src/lib.rs:505-520], a non-device-paced Session's `run_child` assembles `profile` and opens its UHD device. `Session.run` ([session.py]) does not call `_refuse_held(profile)`, bypassing the KL-56 guard.
- **Concrete fix:** Call `if profile is not None: _refuse_held(profile)` in `Session.run` after `_run_request` (leaving `profile=None` alone so a hardware Session's own `sdr.run(spec)` still reaches `KC-37a`).

#### 4. `{severity: minor}` — [python/ezsdr/session.py:1720-1729], [python/ezsdr/session.py:2993-2996]
- **Scenario:**
  1. `sdr.close()` finishes `finish` (`abandoned` stays `False`), sets `self._closed = True`, closes `stdin`, and is interrupted by `KeyboardInterrupt` during `_wait()`, OR `connect()`'s `except BaseException:` (after a promoted `CoercionWarning`) is interrupted during `_close_quietly(connection)` while a REPL traceback (`sys.last_traceback`) keeps `session` alive. A subsequent `connect(profile)` hits `_refuse_held`, sees `abandoned == False` and `_finalizer.alive == True`, and raises `"an open Session of this Python holds ...; close it first: sdr.close()"` even though the server is already shutting down (and in the `connect()` case the caller has no `sdr` handle).
  2. When `_OPEN` holds both an abandoned Session (taking up to 30 s to exit) and a live open Session overlapping `wanted`, `WeakSet` iteration order is arbitrary, so `_refuse_held` can block up to 30 s waiting on the abandoned Session only to raise `Error` for the open Session afterwards.
- **Evidence:** `_refuse_held` ([session.py]) checks only `session._connection.abandoned`, not `session._closed`, and waits and refuses in a single pass; `connect()`'s `except BaseException:` ([session.py]) does not set `session._closed = True` before `_close_quietly(connection)`.
- **Concrete fix:** Set `session._closed = True` before `_close_quietly(connection)` in `connect()`'s `except BaseException:`. In `_refuse_held`, scan for live sessions (`not (session._connection.abandoned or session._closed)`) and raise first; only if none conflict, wait with `_close_quietly` for overlapping abandoned/closing sessions.

#### 5. `{severity: minor}` — [MIGRATING_FROM_V3.md:106], [MIGRATING_FROM_V3.md:121]
- **Scenario:** A user configures `rx_replay: true`, a multi-channel stream (e.g. 2 channels at 15 MS/s on 1 GbE), or two USRPs with `link_gbps: [10, 1]`.
- **Evidence:**
  - Line 121 says `"The rates of one direction are added up over all USRPs and compared with one link (KL-14); a tx_replay radio's transmissions are not counted."` By `RM-32` ([07-radio-model.md]), an **`rx_replay`** radio's receive direction is **also** excluded from the link sum, the sum is per **channel** (`Σ_k (m_k · rate_k)`), and with multiple USRPs the limit is the **slowest** USRP's `link_gbps`.
  - Line 106 says `"Above 25 MS/s a 10 GbE link must be declared (KL-14)"` without clarifying that 25 MS/s is the **sum across channels** in one direction (two 15 MS/s channels need 10 GbE).
- **Concrete fix:** State `"Above 25 MS/s summed over a direction's channels"` in line 106, and in line 121 state `"The channel rates of one direction are added up over all USRPs and compared with the slowest link (KL-14); a tx_replay radio's transmit direction and an rx_replay radio's receive direction are not counted."`

#### 6. `{severity: minor}` — [MIGRATING_FROM_V3.md:27], [MIGRATING_FROM_V3.md:107-108]
- **Scenario:** A user enables `rx_replay: true` or `tx_replay: true` and calls `rx.capture(n)` right after `connect`, calls plain `rx.start()`, passes an odd waveform/record length, or enables both `tx_replay` and `rx_replay` on the example's 2-TX + 1-RX profile.
- **Evidence:** Line 27 states unconditionally `"A stream receives from connect on"`, which is false on an `rx_replay: true` radio (`RM-21`, `KL-64`: receive streams start off at `connect`, plain `rx.start()` without `samples=` is refused by `RM-12`, and `samples` must be even by `RM-29`/`RM-40`). Likewise, `tx_replay: true` refuses odd waveform lengths (`repeat_align_samples = 2`, `RM-29`/`RM-40`) and `tx_replay` + `rx_replay` share the X3xx Replay block's 2 ports per USRP (`RM-28`/`RM-40`).
- **Concrete fix:** Qualify line 27 (`"except on an rx_replay radio"`), and note in lines 107–108 that `tx_replay` requires even-length waveforms, `rx_replay` requires `samples=n` (even) with streams starting off at `connect`, and Replay uses at most 2 channels per USRP across enabled Replay directions.

#### 7. `{severity: minor}` — [MIGRATING_FROM_V3.md:30], [MIGRATING_FROM_V3.md:103]
- **Scenario:** A v3 user migrates `client.setParamToDevice(...)` to `tx.repeat(x, gain=10)` or tries to change `sample_rate` after `connect`, or writes a receive-only profile omitting `"tx"` from `selector`.
- **Evidence:**
  - Line 30 shows `tx.repeat(x, frequency=..., gain=...), rx.start(...) or sdr.tx_channels[0].gain = 10, on a stream at rest`: `frequency`/`gain`/`antenna` arguments to `repeat`/`start` must be dicts keyed by channel (`gain={0: 10}` or `gain={"TX_A": 10}` — a scalar raises `Error` at [session.py:1145]), and `sample_rate` cannot be changed after `connect` (`RM-27`, `KL-35`).
  - Line 103 does not note that both `tx` and `rx` are required keys in `selector` (`RM-28`, [channels.rs:188]); an unused direction must be written `[]`.
- **Concrete fix:** Write `frequency={0: ...}, gain={0: ...}` (and note that `sample_rate` is fixed at `connect`) in line 30, and note in line 103 that both `tx` and `rx` are required (`[]` when a direction is unused).

#### 8. `{severity: minor}` — [MIGRATING_FROM_V3.md:117], [README.md:120]
- **Scenario:** A reader checks why `TX_A` at `frequency=0, sample_rate=200e6` fits inside `{"lo_hz": 0, "hi_hz": 100e6}` in `MIGRATING_FROM_V3.md`, or expects `y[0]` to be `x[0]` after reading `README.md:120` (or uses `next_at` when TX and RX rates differ).
- **Evidence:**
  - [MIGRATING_FROM_V3.md:117] says `"its centre plus and minus half its sample rate, must lie in an allowed band, and its gain must not exceed max_gain_db"` — right after an example whose `centre - rate/2` is `-100e6` Hz, which only fits `0..100e6` because `RM-19` folds negative frequencies (`|f|`) around 0 Hz (and `max_gain_db` is optional in `RM-19`).
  - [README.md:120] says `"A repeated waveform's captures begin at its first sample with sdr.rx.capture(n, at=sdr.rx.next_at(t0, len(x)))"`, omitting the path delay (contrast [MIGRATING_FROM_V3.md:37]: *"at the first sample of the waveform, plus the delay of the path"*) and that `next_at`'s `period` is in receive samples (so `len(x)` assumes equal TX and RX rates).
- **Concrete fix:** Add a brief parenthetical in [MIGRATING_FROM_V3.md:117] noting folding below 0 Hz (`|f|`) and that `max_gain_db` is optional; in [README.md:120], say `"begin at the same place in the period (its first sample plus the path delay, when TX and RX share a rate)"`.

#### 9. `{severity: minor}` — [design/16-easy-api.md:278], [design/16-easy-api.md:381] (residual from `first-review.md` Finding 5)
- **Scenario:** Auditing spec-to-test coverage for `EA-17h`.
- **Evidence:** [16-easy-api.md:278] still cites only `test_ea_17_the_default_timeout_is_still_n_over_rate_plus_one` for the host radio's default (omitting `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead`), and the Tests table row at [16-easy-api.md:381] omits the three new `at` cases (`1.17`, `1.13`, `1.13` s) added to `test_ea_17h_the_default_timeout_counts_what_is_booked`.
- **Concrete fix:** Mention `test_ea_17_the_default_timeout_counts_from_an_at_still_ahead` at line 278 and the three `at` cases at line 381.

#### 10. `{severity: minor}` — [python/tests/test_easy_api.py:1360-1365] (residual from `first-review.md` Finding 6)
- **Scenario:** Regression checking `"nothing is raised or warned"` on a dropped `Session` ([16-easy-api.md:139]).
- **Evidence:** Line 1364 asserts only `EzsdrWarning` is absent (`[w for w in caught if issubclass(w.category, ezsdr.EzsdrWarning)] == []`), ignoring `ResourceWarning` or other warnings during collection, and no test injects an `OSError` from `connection.close()` on GC drop (replacing `_close_quietly` with `Connection.close` in `weakref.finalize` would still pass).
- **Concrete fix:** Assert `caught == []` (or check no `EzsdrWarning` and no `ResourceWarning`), and add a small mocked-connection test verifying an `OSError` from `connection.close()` during GC collection is suppressed.

---

**Verdict: FAIL**

*Skipped/not checked:* Did not run the live `ezsdr-server` integration tests or `rules.py` git-diff mode (this disposable directory has no `.git` and no built server binary; only mocked Python tests (`69` passed) and mutation-anchor uniqueness across all 22 touched rows were executed). Risk is that live server-side interactions in the new `EasyApi` / `test_examples.py` tests were verified by code inspection rather than live execution.
