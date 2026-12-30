## Major findings re-check

1. **Major 1 (`t["domain"]` mutation leaving stale `_rate`/`_root`) — Repaired.**
   - session.py, session.py: `Instant.__init__` keeps an independent copy `self._domain = dict(point["domain"])`; `_unchanged()` raises `ezsdr.Error` whenever `self["domain"] != self._domain`, and is called for both `self` and `other` in `_with()` (including when `same` is `True`) and in `__add__()` (covering `+`, `radd`, and `t - s`).
   - Checked in Python: in-place mutation (`p["domain"]["local"] = 99`), domain replacement (`p["domain"] = dict(t["domain"])`, `p["domain"] = None`), `t.copy()`, `copy.copy(t)`, `copy.deepcopy(t)`, and `pickle` protocols 0–5 all preserve `Instant`, its metadata, and distinct `self["domain"]`/`self._domain` dicts, and raise `ezsdr.Error` after mutation. No new major fault.

2. **Major 2 (missing `Instant.__rsub__`, `plain_dict - instant` raising `TypeError`) — Repaired.**
   - session.py: `__rsub__` handles `_is_point(other)` and returns `NotImplemented` otherwise.
   - Checked in Python: `plain - instant` gives the right sign and rate across same clock, SampleClock vs primary root, and secondary-root SampleClock vs its root; non-point left operands (`1`, `0.1`, `np.float64(0.1)`, `np.int64(1)`, `{}`, `True`, `"0.1"`, `Decimal("0.1")`, `Fraction(1, 10)`, `None`) still raise `TypeError`.
   - Brings one non-blocking Minor (`-0.0` on equal instants; see below).

3. **Major 3 (`Session._instant` dropping rate on a non-primary root `SampleClock`; asymmetric rate lookup in `_with`) — Repaired.**
   - session.py, session.py: `_instant` reads both `root_ticks_per_tick` and `nominal_rate` from the `SampleClockRecord`, which the Kernel derives exactly as `root_tick_rate / root_ticks_per_tick` (TM-10, domain.rs), so `rate * root[2]` recovers the exact root tick rate on any root. `_with` returns `rates[0] or rates[1]`, making subtraction symmetric when only one side knows the rate.
   - Checked in Python with non-primary roots, fractional root rates (`1000/3` Hz), and fractional `root_ticks_per_tick` (`5/7`, `200/3`). No new fault.

## "Left" items in instant-dispositions.md

- **Minor 4 (repeat `status` for unlisted clock; allocation order repaired at session.py):** **Justified.** `outs` is now allocated before `starts` and `_read_into`. On `ezsdr-server` (lib.rs), `Request::Status` always returns `Handled::ok` with every registered `SampleClockRecord` of the Run (domain.rs), which `Session._clock` caches, so a live server is queried at most once per `_pieces` call.
- **Minor 5 (`bool`/`str` `"ticks"` in a plain dict):** **Justified.** No server or Spec `TimePoint` document has non-integer `ticks`, and EA-16j's `TypeError` clause addresses passing a `bool`, `str`, or non-`TimePoint` document as the operand.
- **Minor 7 (`Session.__init__` calling `self._instant` before `_ended_raised` init):** **Justified.** Verified in lib.rs that `connected["start_instant"]` and `connected["now"]` are both on the primary root by construction (EA-10).
- *(Minor 6, `t.copy()`, is repaired at session.py.)*

## Spec and README truth

- **EA-16j (16-easy-api.md, 16-easy-api.md):** True. All 8 listed instant producers (`now`, `after`, `next_pps`, `next_at`, `sleep`, `wait_until`, `start_instant`, `Piece.start` across `Session._pieces_of`, `Session.pieces`, and `RunResult.pieces`) return `ezsdr.Instant`; exact comparisons, `t ± s`, `t2 - t1` (with either side a plain `TimePoint` dict), mutated-`domain`/cross-Run/unknown-clock/unknown-rate `Error`s, and post-Session/`pickle`/Manifest placement all hold. All 10 mutation anchors `ITM-1`..`ITM-10` in mutations.json match session.py once.
- **README.md ("Instants, streams and errors"):** True. Every statement and the example hold now.

## Minor findings (non-blocking)

1. **Minor — `plain - instant` returns `-0.0` when equal**
   - **Location:** session.py
   - **Exact inputs:** `t = sdr.start_instant; dict(t) - t` (or `clock["origin"] - piece.start` when `piece.start["ticks"] == 0`) returns `-0.0` (`str` is `"-0.0"`, `math.copysign(1.0, diff) == -1.0`), whereas `t - dict(t)` returns `0.0`.
   - **Concrete fix:** `return 0.0 - (self - other) if _is_point(other) else NotImplemented` (or compute `a, b, rate = self._with(other); return float((b - a) / self._known(rate))`).

2. **Minor — deleting `"domain"` from an `Instant` raises `KeyError`/`TypeError` instead of `ezsdr.Error`**
   - **Location:** session.py, session.py
   - **Exact inputs:** `d = t.copy(); del d["domain"]`; `d + 0.1`, `d < t`, `t < d`, `d - t` raise `KeyError: 'domain'`, and `t - d` raises `TypeError`. (Never silently miscomputes.)
   - **Concrete fix:** Use `self.get("domain") != self._domain` in `_unchanged()` and call `self._unchanged()` before `self["domain"] == other["domain"]` in `_with()`.

---

*Not checked:* did not build `ezsdr-server` or run the live `unittest` / `cargo test` / `rules.py` / `remote_mutate.py` suites (read-only re-check; verified by code reading and isolated read-only Python checks on `Instant`/`_instant`/`_manifest_instant`). Risk: full server-backed `test_ea_16j_*` tests and mutation execution remain to be confirmed by the gate run.

PASS
