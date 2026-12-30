## Failure scenarios feared & code check

1. **Silently wrong comparison, sum, or difference across clocks or after dict mutation**
   - *SampleClock vs root & two receive starts:* Checked in session.py and session.py. Exact `Fraction` conversion `origin + ticks * per` onto the shared root is algebraically right, and `rate * per` recovers the root rate for subtraction. **However**, on a **non-primary root** in a live `Session`, `Session._instant` drops the rate (`_rate = None`) even though `SampleClockRecord` carries `nominal_rate` (**Major 3**), and mutating `t["domain"]` in place leaves stale `_rate`/`_root` that silently miscompute comparisons, sums, and differences (**Major 1**).
   - *Session vs child Run or another Session:* Checked in session.py and session.py. Both `connected["run"]` and `manifest["run"]["id"]` carry unique `RunId`s; `_with` rejects `other._run != self._run` with `Error`. `Session.pieces` uses `_child_instants` (`_manifest_instant(child_manifest)`) for child Run artifacts.
   - *Plain `TimePoint` documents:* `instant < plain`, `plain < instant`, and `instant - plain` work. **`plain - instant` fails with `TypeError`** because `Instant` defines no `__rsub__` (**Major 2**). Malformed plain dicts with `bool`/`str` `"ticks"` are silently parsed by `Fraction` (**Minor 2**).
   - *After Session end & after `pickle`/`deepcopy`:* Checked in session.py and executed in Python across pickle protocols 0–5, `copy.deepcopy`, and `copy.copy`. `Instant` stores only plain data (`str`/`Fraction`/`dict`/`tuple`), no `Session`/`Connection` reference; `pickle` and `deepcopy` preserve `_run`, `_rate`, `_root` and work after `Session.close()`.
2. **Rounding of negative/fractional seconds, numpy scalars, non-integer rates**
   - Checked in session.py, session.py, and executed in Python with `Fraction(1000, 3)` rate and numpy scalars (`float64`, `float32`, `float16`, `int64`, `uint64`, `bool_`, `timedelta64`, `ndarray`, `NaN`/`inf`), `Decimal`, and `Fraction`.
   - `t + s` computes `ticks + math.ceil(s * rate)` and `t - s` computes `ticks + math.ceil(-s * rate)` (e.g. at 1 GHz, `t - 1.1 ns` is `-1` tick; at `1000/3` Hz, `t + 0.001` is `+1` tick and `t - 0.001` is `0` ticks), matching `Session.after` and EA-16j's `ceil(±s · rate)` exactly.
   - `__array_ufunc__ = None` ensures `np.float64(0.1) + t`, `np.float32(0.001) + t`, `np.int64(1) + t` delegate to `Instant.__radd__`; `np.bool_`, `np.timedelta64`, `ndarray` raise `TypeError`; `NaN`/`inf` raise `ValueError`; `np.float64(0.1) - t` raises `TypeError`.
3. **The added `status` request in `pieces`** (session.py, session.py, session.py)
   - *Lose a capture held in memory?* `starts` (and its `status`) runs **before** `_read_into(artifact)`, so a failure/interrupt in `status` does not consume a `mem:` capture (though `outs` allocation happens after `starts` rather than before, and on a device-paced Session with tight `capture_memory` the extra round-trip adds a small latency window before `read`; **Minor 1**).
   - *Hide the Run's end?* No. On `ezsdr-server` (lib.rs), `status` succeeds (`ok`) even in `CleanedUp`; and if a server/mock raises `RunEnded`, `Session._instant` restores `self._ended_raised = told` (session.py), so `close()` still reports the Run's end and the next call still raises `RunEnded`.
   - *Swallow a warning?* No. `_call({"op": "status"})` updates `self._seen = max(self._seen, result["events"])` without advancing `self._cursor` or touching `self._queue`/`self._raised` (session.py). In `_pieces_of`, `_tell` runs before `_pieces`, so promoted warnings still raise before `status` and `read` (EA-16d).
   - *Place a piece on a wrong clock?* No for single-Run or child-Run clocks: within a Run `ClockDomainId` is unique and immutable (TM-11/TM-12), derived-of-derived clocks cannot exist (TM-3), and child artifacts are mapped via `_child_instants` (keyed by `_identity(artifact)`, whose `uri` embeds the RunId, lib.rs). Only an unlisted clock causes redundant `status` calls (**Minor 1**), and a SampleClock on a secondary root loses its rate (**Major 3**).
4. **Old plain-dict callers (`JSON`, `==`, mutation, copies)**
   - `json.dumps(t)` and `_client.encode_header` serialize `Instant` identically to a plain `dict`.
   - `==` inherits `dict.__eq__` (compares documents, so `t == dict(t)` and `sdr.now == sdr.start_instant` keep working; note two Runs' instants with equal `{domain, ticks}` are `==` while `<` raises `Error`, as EA-16j specifies).
   - `t.copy()` returns a plain `dict` (**Minor 3**); mutating `t["domain"]` breaks `Instant` invariants (**Major 1**).
5. **Truth of every sentence in README, docstrings, and EA-16j**
   - README.md: The example runs cleanly in logic (non-overlapping `aligned` requests in sorted order, `float` keys, `Piece.start - t0` across SampleClock and root). All sentences hold except `t1 - t0` fails when `t1` is a plain `TimePoint` dict (**Major 2**).
   - design/16-easy-api.md & EA-16j: All 8 listed instant producers return `Instant`; `t2 - t1` with a plain `TimePoint` dict on the left fails (**Major 2**); secondary-root SampleClock rate is wrongly reported as unknown in a live `Session` (**Major 3**); malformed `"ticks"` (`bool`/`str`) does not raise `TypeError` (**Minor 2**).
   - Docstrings in session.py, session.py, session.py, session.py, session.py: Accurate aside from Major 1–3 above.

---

## Findings

### 1. Major — Mutating `t["domain"]` leaves stale `_rate`/`_root`, causing silently wrong comparisons, sums, and differences
- **Location:** session.py:466-487
- **Exact inputs & wrong result:**
  - `p` is `Piece.start` on SampleClock `{"node": 0, "local": 1}` (`_rate = 10**6`, `_root = ({"node": 0, "local": 0}, 2_000_000_000, 1000)`), `t` is `sdr.start_instant` (`{"domain": {"node": 0, "local": 0}, "ticks": 2_000_000_000}`, `_rate = 10**9`, `_root = None`).
  - Mutate `p["domain"]["local"] = 99` (allowed by `dict` subclass and explicitly commented `# the caller's to change` on line 468):
    - `p < t` silently uses the stale `p._root` (comparing as if `p` were still on domain `local: 1`) instead of raising `ezsdr.Error` ("relation of the clocks ... is not known").
    - `p + 0.001` silently adds `1000` ticks using stale `_rate = 10**6` instead of raising `ezsdr.Error`.
  - Mutate `p["domain"] = dict(t["domain"])` (now same domain as `t`):
    - `p - t` takes the `self["domain"] == other["domain"]` branch and divides root ticks by `p._rate` (`10**6`) instead of `10**9` — **silently off by 1000×**.
  - Mutate `t["domain"] = dict(p["domain"])` (unmutated `p`):
    - `t - p` divides sample ticks by `t._rate` (`10**9`) instead of `10**6` — **silently off by 1000×**.
- **Concrete fix:** Snapshot `self._domain = dict(point["domain"])` in `Instant.__init__` and add a helper:
  ```python
  def _meta(self) -> Tuple[Optional[Fraction], Optional[Tuple[dict, Fraction, Fraction]]]:
      return (self._rate, self._root) if self.get("domain") == self._domain else (None, None)
  ```
  Use `_meta()` in `_at`, `_with`, and `__add__` so any mutation to `self["domain"]` invalidates the cached `_rate` and `_root` (raising `Error` on unknown clock/rate rather than silently miscomputing).

### 2. Major — Missing `Instant.__rsub__`: `plain_dict - instant` raises `TypeError`
- **Location:** session.py:515-519
- **Exact inputs & wrong result:**
  - `t = sdr.start_instant`, `plain = {**t, "ticks": t["ticks"] + 1}` (or `event["time"]` from `wait_for`/`events()`, or `clock["origin"]` from a Manifest).
  - `plain - t` raises `TypeError: unsupported operand type(s) for -: 'dict' and 'Instant'`, even though `t - plain` returns `-1e-9` and `plain < t` / `t < plain` both work.
- **Concrete fix:** Add `__rsub__` to `Instant`:
  ```python
  def __rsub__(self, other: Any) -> Any:
      if _is_point(other):
          a, b, rate = self._with(other)
          return float((b - a) / self._known(rate))
      return NotImplemented
  ```
  (Non-point left operands such as `1 - t`, `np.float64(0.1) - t`, and `{} - t` still return `NotImplemented` and raise `TypeError`.) Add coverage in `test_ea_16j_instants_order_and_count_in_seconds` (`plain - later`) and `test_ea_16j_instants_of_two_runs_do_not_go_together` (`clock["origin"] - piece.start`).

### 3. Major — `Session._instant` drops the tick rate of any `SampleClock` on a non-primary root, and `_with` checks only `self._rate`
- **Location:** session.py:527-532, session.py:2042-2051, session.py:478-487
- **Exact inputs & wrong result:**
  - A live `Session` with primary root `R0 = {"node": 0, "local": 0}` (`1 GHz`) and a second device's SampleClock `S1 = {"node": 1, "local": 1}` with `root = {"node": 1, "local": 0}`, `root_ticks_per_tick = {"num": 200, "den": 1}`, `origin = {"domain": {"node": 1, "local": 0}, "ticks": 0}`, `nominal_rate = {"num": 1_000_000, "den": 1}` (always present on `SampleClockRecord`, domain.rs:212).
  - `Session._instant` passes `rates = {_key(self._root): self._rate}`, so `rates.get(_key(clock["root"]))` is `None` and `Piece.start` gets `_rate = None`.
  - Both `p1 + 0.001` and `p2 - p1` (even for two pieces on `S1`) raise `ezsdr.Error: EA-16j: the rate of the clock {'node': 1, 'local': 1} is not known here`, whereas `RunResult.pieces` (via `_manifest_instant`) computes them.
  - Additionally, in `Instant._with`, if `a` has `_rate is None` (e.g. a secondary-root `Instant` or a `RunEnded` fallback) and `b` has a known `_rate` on the same domain or same root, `a - b` raises `Error` while `b - a` succeeds.
- **Concrete fix:**
  1. In `_instant` (session.py:531-532), fall back to `clock.get("nominal_rate")` when the root is absent from `rates`:
     ```python
     per = Fraction(clock["root_ticks_per_tick"]["num"], clock["root_ticks_per_tick"]["den"])
     root_rate = rates.get(_key(clock["root"]))
     nominal = clock.get("nominal_rate")
     rate = root_rate / per if root_rate is not None else (None if nominal is None else Fraction(nominal["num"], nominal["den"]))
     return Instant(point, run, rate, (dict(clock["root"]), Fraction(clock["origin"]["ticks"]), per))
     ```
  2. In `Instant._with`, select the rate symmetrically from `self` or `other` (whichever knows it, converting by its `_root[2]` when comparing on the common root).

### 4. Minor — `_Readers._pieces` sends `status` once per piece for an unlisted clock and before allocating `outs`
- **Location:** session.py:1648-1650, session.py:2033-2040
- **Exact inputs & wrong result:**
  - An artifact with `k` runs whose `m["first"]["domain"]` is absent from `status["sample_clocks"]` (or when `status` raises `RunEnded`, which `Session._instant` catches): `starts = [instant(...) for ...]` calls `self._status()` `k` times instead of at most once.
  - If allocating `outs` raises `MemoryError`, `status` was already sent on line 1648 (though `read` was not, so a `mem:` capture is not lost).
- **Concrete fix:** Allocate `outs` before `starts` (still before `_read_into`), and guard the refresh in a per-`_pieces` lookup (as `_late_ms` and `_When._ticks` do) so `status` is sent at most once per `_pieces` call.

### 5. Minor — Malformed plain dicts with `bool` or `str` `"ticks"` are accepted by `Instant` instead of raising `TypeError`
- **Location:** session.py:478-484, session.py:650-651
- **Exact inputs & wrong result:**
  - `t < {"domain": t["domain"], "ticks": True}` returns `False` (`Fraction(True) == 1`) and `t < {"domain": t["domain"], "ticks": "0"}` returns `False` (`Fraction("0") == 0`) instead of raising `TypeError`; `t - {"domain": t["domain"], "ticks": "x"}` raises `ValueError` instead of `TypeError`.
- **Concrete fix:** Keep `_is_point` unchanged for `_is_instant` (which intentionally lets malformed `"ticks"` reach the server), and in `Instant` check `isinstance(v["ticks"], (int, np.integer)) and not isinstance(v["ticks"], (bool, np.bool_))` before converting (returning `NotImplemented` otherwise).

### 6. Minor — `Instant.copy()` strips the `Instant` type
- **Location:** session.py:459-473
- **Exact inputs & wrong result:** `t.copy()` inherits `dict.copy()` and returns a plain `dict` (dropping `Instant` operators), while `copy.copy(t)` and `copy.deepcopy(t)` return `Instant`.
- **Concrete fix:** Define `def copy(self) -> "Instant": return Instant(self, self._run, *self._meta())` on `Instant`.

### 7. Minor — `Session.__init__` calls `self._instant` before `_clocks`/`_ended_raised`/`_closed` are initialized
- **Location:** session.py:1821
- **Exact inputs & wrong result:** If a test fixture builds `Session(conn, connected)` with `connected["start_instant"]["domain"] != connected["now"]["domain"]`, `self._instant` enters `self._clock` and raises `AttributeError: 'Session' object has no attribute '_ended_raised'`. (Cannot happen with real `ezsdr-server`, where both are on the primary root.)
- **Concrete fix:** Construct `self.start_instant = Instant(connected["start_instant"], self.run_id, self._rate)` directly (or move `self.start_instant = self._instant(...)` after line 1859).

### Test-coverage notes (non-blocking)
- test_easy_api.py:569-618 does not cover `next_pps` returning `Instant`, a non-integer root rate or `root_ticks_per_tick`, `plain - instant`, `t["domain"]` mutation, a secondary-root SampleClock in a live `Session`, a top-level `ezsdr.run` `RunResult.pieces`, or `Session._instant` catching `RunEnded`.

---

## Verification scope

- **Verified by reading (and targeted read-only Python checks on `Instant`):** change.diff, python/ezsdr/\_\_init\_\_.py, python/ezsdr/_client.py, python/ezsdr/session.py, design/16-easy-api.md, README.md, python/tests/test_easy_api.py (`test_ea_16j_*`, `next_pps`, mutation tests), python/tests/test_capture_memory.py (`Pieces`), python/tests/test_telling.py (`pieces` tests), crates/ezsdr-kernel/src/manifest.rs, crates/ezsdr-kernel/src/time/domain.rs, crates/ezsdr-server/src/lib.rs, and crates/ezsdr-sink-capture/src/lib.rs.
- **Not checked / skipped:** Did not build `ezsdr-server` or run the full `unittest` or `cargo test` suites (read-only review); did not run `plan/maintenance/tools/rules.py` against the spec diff. Risk: live integration tests against `ezsdr-server` and rule-lint checks remain to be run after fixing Majors 1–3.

FAIL
