# #73 S4 — brief (the Python client)

---- brief-s4.md

# #73 S4 — the Python client (`keep=`, the pre-send check, `CaptureGap`, `pieces`)

Worktree `~/local_work/Ez-SDRv4-n73`, branch `work/n73s4` (from main 403ea975, where S2+S3 landed). Never touch the main tree `~/local_work/Ez-SDRv4` (lane 1) or `v3/`. No commits, pushes or rebases. Temp files on /tmp; `PYTHONDONTWRITEBYTECODE=1`; venv `~/.cache/ezsdr-venv`; `EZSDR_SERVER` = the `ezsdr-server` binary built from this worktree (its `.cargo/config.toml` sets the target dir); kill by PID only; never run `mutate.py` or apply a mutant in a tree; `cargo fmt --all` if you touch Rust.

**Risk: not risky** (AGENTS §9 step 1: Python client and documents; no queue, deadline, identity, lifecycle or FFI change on the server). No test plan step; self-review waived — the review that remains is Sol's code review at the end, then the gate.

**The design is settled** in `plan/phase8/53-capture-in-memory.md` (decisions D1, D5 改め, D6, D7, R2, R4, Fable m1/m4/n8; §1 table, the error table, §(f), §6's S4 row, and the S4 sequences Q38–Q53 in §6/"### S4"). Implement exactly that:
- `rx.capture(n, at=None, timeout=None, *, keep=False)` and `rx.request(n, at=None, *, keep=False)`: default in memory (`sink.capture_in_memory`), `keep=True` a file (`sink.capture`) as today.
- `connect(capture_memory=…)` / `Session.capture_memory` mapped to the protocol's `capture_memory_bytes` (S3); check the name note 53 uses against what S3 shipped and say which you used.
- The pre-send check (D5 改め): `keep=False` with `n × channels × 8 > capture_memory` raises `ezsdr.Error` before sending (its text in note 53's error table), nothing reaches the server.
- One whole-capture judgement (§(f): move today's `samples()` check, `python/ezsdr/session.py`) used by `result()`, `samples()`, `RunResult.capture` and `pieces()`'s pre-check; `ezsdr.CaptureGap(Error)` with `.artifact`, raised before any `read`.
- `sdr.pieces(artifact)` → `list[ezsdr.Piece]` (`Piece(start, samples, invalid)`), the size check before sending, one buffer allocated from `size_bytes` before the read (m4: a `MemoryError` before sending leaves the Session and the bytes intact).
- `not_held` surfaces as `ServerError` with kind `not_held`.
- Export `CaptureGap`, `Piece` from `ezsdr/__init__.py`.
- Texts: EA-16/17/18 in `design/16-easy-api.md` (rule format, `*Test:*` lines) and the `KNOWN_LIMITATIONS.md` entries note 53 assigns to S4 (KL-5, KL-21, KL-22, and KL-52's "Until the Python client's `keep=` step" clause) — **draft KL changes only in your report, do not edit KNOWN_LIMITATIONS.md** (the owner decides KL text). Any new user-visible error text not already in note 53's table: draft it in the report and stop to ask before pinning it.

Tests: Q38–Q53 in `python/tests/test_easy_api.py` (or a new file beside it), each named after its rule; existing tests that assumed a file by default are audited (Δ5): list each, what it asserted, and whether it now passes `keep=True` or asserts the memory path. Run the full Python suite on 3.14 and the 3.9 container (command in handoff §5) — Q52. Mutation rows (Python: exact substrings) for: the pre-send check, `CaptureGap` before `read`, `partial`, the piece boundaries and `invalid`, the default `keep=False`; each with its killer; do not run them. `python3 plan/maintenance/tools/rules.py --base 403ea975` must pass. Save the final suite outputs to `/tmp/n73-s4-py314.txt` and `/tmp/n73-s4-py39.txt`.

Report in Japanese, under 35 lines: files, tests (name → Q) with counts, the Δ5 audit, rows with killers, KL drafts, any new text needing the owner, deviations, open questions.
