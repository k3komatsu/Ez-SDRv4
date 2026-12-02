# #97 S1 — dispositions of Sol's code review (sol-code.md), decided by the orchestrator

Full lists before the review: 3983/3985; J199 survived (its test asserted `session.read` not called; the path is now `_read_into`) — retargeted by the orchestrator (d4c475e0), J199 killed. Orchestrator review: no major.

| # | Sev | Finding | Disposition |
|---|---|---|---|
| 1 | major | one-channel `bytes` input to `samples()` returns shape `(1, n)` (copy taken before the row is selected) | **adopted**: select row 0 first, copy only when not writable; a test on `bytes` one-channel asserting shape `(n,)` |
| 2 | major | size-mismatch path reads the whole advertised body into memory; a large mismatch raises MemoryError and abandons the Session | **adopted**: drain the mismatched body through a bounded chunk (64 KiB) and discard it; the `Error` keeps the advertised byte count; a test whose fake stream records read sizes (none > 64 KiB) and the Session continues |
| 3 | minor | Q4/Q5 stop short of the framing loop | **rejected**: `write_reply`'s error reaches `frames` through the same `?` every write error uses, pinned by `ea_15_every_exit_writes_the_manifest`; Sol confirms the propagation by reading |
| 4 | minor | N97-4 and N97-6 change more than their names | **adopted**: narrow N97-4 to allocation order only; N97-6 is retargeted with fix 1 to the copy only |
| 5 | minor | fixture dependencies | **partly adopted**: the pure NumPy copy test moves to `SampleValidity`; `read_stream.rs` cleans its scratch directory on drop. Rejected: sharing the Session setup with `protocol.rs` (its helpers are private to that binary; moving them is churn beyond this step) |
| notes | — | per-slice 64 KiB check | not adopted (Q3's RSS bound covers the promise) |

Re-check after the fix: Terra alone (small client fix, AGENTS §9).

## Re-check (GPT-6.1 Terra, terra-recheck.md): no major
| # | Sev | Finding | Disposition |
|---|---|---|---|
| R1 | minor | N97-4 calls `_allocate` after `read` but keeps a preallocated `bytearray`, so it models the helper's call order, not the buffer's | **rejected**: production allocates the read buffer only through `_allocate`, so the helper's call order is the allocation order; the extra `bytearray` only keeps the mutant runnable. Minor only: no further re-check |

## Count (source / severity / mechanism)
- Orchestrator: 1 (J199's test asserted the old path; a stale test after the step's own path change) — mechanism none.
- Sol: 2 major (one-channel `bytes` shape regressed; unbounded drain on a size mismatch), 3 minor, 2 notes — mechanism none for both majors (slips in this step's new code, not a recurring design mechanism; checked against `plan/maintenance/failure-mechanisms.md`).
- Terra re-check: 1 minor (rejected).

## Gate
`gate.py` (n97, `n97-gate.json`): every step PASS except mutation 3985/3987 — phase7/G09 (known survivor) and maintenance/J317 `BASELINE FAILED`: the unmutated `ur_33_a_shutdown_with_a_report_read_that_fails_at_once_still_joins_uhd_tx` (a `"kill": "bound"` row in `provider/tx.rs`, which S1 does not touch) failed once under the 16-shard load; rerun alone on sim02 it passed its baseline and was killed. Recorded as an observation of a load-sensitive test, as J293's in item 8g; a recurrence is investigated as #60's continuation. Decided by the orchestrator.
