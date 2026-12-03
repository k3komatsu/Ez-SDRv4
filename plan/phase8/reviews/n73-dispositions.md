# #73 S2+S3 — decisions and the disposition of every finding

---- decisions.md

# #73 S2+S3 — decisions (2026-12-03)

- (b) decided by the orchestrator: when the captures in progress alone exceed C, eviction cannot make room, so no completed capture is evicted and the writing capture is not held. This applies note 53 §3(c)'s own principle ("入りえない capture のために他を追い出すのは害だけ") at block time; the owner's D5改め (oldest first, only when needed) is unchanged.
- `warm` on the control path kept (decided by the orchestrator: the decision-16 aim, first touch off the data thread; the ~0.3 s/GiB delay of the submit reply goes into KL-52).
- Test-only constructor `with_chunk_bytes`: `#[doc(hidden)]` (orchestrator).
- T-S3-08 fallback to Sink-level T-S2-19 if the server-level two-recorder test cannot be built cleanly (orchestrator).
- (a) OWNER 2026-12-03 「はい，それが良いと思います」: the cap counts each capture in whole 64 KiB chunks, rounded up (refines R1); a `capture_memory` below 64 KiB holds nothing. Rejected: trimming the last chunk to its exact size at completion.

## After Sol's plan review (2026-12-03, plan-dispositions.md)
- `warm` on the control path WITHDRAWN (Sol M2/M3, orchestrator): one store-owned refill thread keeps a bounded pre-touched reserve; data thread falls back to allocate+touch (counted). See P2.
- T-S3-08 fallback WITHDRAWN (Sol M8): the real two-recorder server test is required.
- `with_chunk_bytes` public-hidden constructor WITHDRAWN (Sol M6): a private scoped seam instead.
- (a) stands: the owner approved it with its consequences stated (small capture costs a chunk; < 64 KiB holds nothing). Sol's byte-accounting alternative rejected (P1). Asked the owner (plain text): refusals/errors state the rounded charge.

## Plan v2 open questions (orchestrator, 2026-12-03)
- O1 seam: `test-support` feature on a self dev-dependency (server precedent `ezsdr-server/src/lib.rs:20-23`) — accepted; no in-crate cfg(test) copy of the Rig.
- O2 `Send` of `Handled`/`Server`: phase B checks it first (compile) and uses §10 O2's fallback if not.
- O3 Q53 counters: in-process read through the `test-support` accessor; no stderr line.
- OWNER 2026-12-03 「#73の件はそれでokです」: refusals and errors state the rounded charge and say it is counted in whole 64 KiB chunks (plan v2 §3.5, EA-5b draft confirmed).
- R-S3-04 (re-insert/peek after take) dropped at server level: no server-side anchor (peek returns no bytes); take-once is covered by S2's rows (orchestrator, 2026-12-03).
- OWNER 2026-12-03 「推奨でok」: not_held 'needed' text = draft A (no in-progress total); NotHeld::Needed carries no in-progress figure.

---- plan-dispositions.md

# #73 S2+S3 — Sol test-plan review dispositions (decided by the orchestrator unless marked owner)

Review: sol-plan.md (Sol 6.2 high) on test-plan.md v1.

| # | Sol | Disposition |
|---|---|---|
| P1 | M1: whole-chunk charging changes R1; keep written-byte accounting, with a layout that bounds physical storage (partially filled chunks). | **Owner decision (a) stands** (owner 2026-12-03, after R1, with this very consequence stated: a cap below 64 KiB holds nothing, small captures cost a chunk each). Sol confirms the physical-memory problem the decision answers; its alternative (several captures packed into shared chunks) makes eviction, take-once and the out-of-cap body span captures that share a chunk — more state for little gain. Not a refuted premise, so not reopened. Follow-ons Sol lists: the S4 pre-send check and the error texts state the rounded figure (the byte count in a refusal is the rounded charge, and says so); "effective capacity" = ⌊C / 64 KiB⌋ chunks, stated in EA-10's text. |
| P2 | M2: `warm` at submit delays admission (warms before `submit` samples now), under-estimates (n×8 for 2 channels), misses `SetParameter`, and `cap_chunks − total` underflows when the pool holds an out-of-cap body's chunks; allocation outside the mutex needs reservation/recheck. | Adopted. **`warm` is dropped.** Decision 16 is re-decided by the orchestrator: the store owns **one refill thread** that keeps a bounded reserve of pre-touched free chunks ahead of the writers (low-water / high-water marks the plan fixes from the rate arithmetic), never growing the pool past ⌊C/64 KiB⌋ + the out-of-cap body's chunks; the data thread takes a pre-touched chunk when one is free and otherwise allocates and touches one itself (counted, a fallback, never a refusal). Started with the store at connect, idle until the first in-memory request, ended with the store. Checked arithmetic everywhere (`i64::MAX` samples, `u64::MAX` cap). Tests: the writer outrunning the refill (fallback counted, bytes correct), the reserve bound, the pool bound with an out-of-cap body, thread end at Session end. Rejected: touching all of C at connect (every Session commits C of RSS and pays ~0.15–0.7 s per GiB at connect); data-thread allocation only (cold-pool first touch is ~3.2 GB/s against a 1.6 GB/s 200 MS/s stream: Sol M3 arithmetic). |
| P3 | M3: 64 KiB rationale gives no data-thread budget; Q53 must exercise cold growth and refill. | Adopted: 64 KiB is a provisional internal size; Q53 (first bench after S3) gets a cold-pool cell (fresh Session, no warm reuse) beside warm reuse, and reports the fallback count. |
| P4 | M4: lock tests stop before the dangerous operation; keep the lock-held-during-write mutant with a non-blocking assertion from the real writer and the announcement hook; a paced insert ordered during the write; blocking `peek`/same-thread advance turn regressions into hangs. | Adopted. The lock-held-while-writing row returns (killed by a `try_lock` assertion from inside the writer, or declared `"kill": "bound"` with the infra marker). No blocking waits in tests without a note-51 bound. |
| P5 | M5: eviction fixtures cannot reach their states (block granularity). Owner item (b) endorsed with a concrete fixture. | Adopted: rebuild T-S2-04/18/19 with reachable splits; use Sol's cap-10 fixture for (b) and R-S2-05/06/07; finish both requests and check both records. |
| P6 | M6: allocation failure tested only synthetically and too early; the eviction commit point; failure on a later allocation must not evict H; full hash/size/continuity of a not-held capture; T-S2-06 `begin` cannot fail; private seam, no public constructor; RSS threshold is not an oracle. | Adopted: a private, scoped allocation-failure seam (`cfg(test)` or a crate-private hook) at the production chunk size; eviction commits only once the append is known to fit; a late failure leaves H readable; RSS only as a diagnostic. |
| P7 | M7: memory-bound and in-flight test need a full-cap body paused mid-write and repeated cycles; exact bytes from distinct patterns; pool high-water and reuse; the invariant excludes the out-of-cap body correctly. | Adopted. |
| P8 | M8: keep the real two-recorder server test (both RX streams active, distinct patterns, reverse-order reads, shared-cap pressure); same ActionId on two outputs at store level; T-S3-08 fallback rejected. | Adopted; the fallback I had accepted is withdrawn. |
| P9 | M9: the reported-artifact gate needs a store-ready, pre-delivery read case. | Adopted. |
| P10 | M10: no give-back approved; T-S3-13 must fail through `serve` (error returned, disconnect Manifest, no trailing request served); the borrowed reply keeps chunks out until `Handled` drops. | Adopted. |
| P11 | M11: lifetime and P1 tests: last owner of the pool goes at Session end; partial B record after finish; child Run with parent bytes held; one history with A read early / late / evicted / not held compared whole; `capture_memory_bytes` absent from profile and Manifest. | Adopted. |
| P12 | M12: existing rows J182 and the hash/size/metadata/announcement anchors move in S2; Phase 6 F18 in S3; per-row package/binary/filter; cited test names present at each commit. | Adopted: the plan's §rows lists every existing row each sub-step re-anchors, with its old verdict preserved. |
| P13 | Minors (weak assertions, timing evidence via note-51 markers and action-id cursors, HD/EA/KL-27 text, rule format, framed invalid `capture_memory_bytes` then a valid request, OQ1 measurement method). | Adopted. |
| — | Notes (keep the private mutex, typed key, `emit_answer`, no `status` field, no `abandon`; Q34 dropped). | Agreed. |

---- recheck-dispositions.md

# #73 S2+S3 — plan v2 re-check dispositions (Terra terra-recheck.md "T", Opus opus-recheck.md "O"); decided by the orchestrator

The plan was re-checked once (AGENTS §9 step 3); no second re-check. The implementer folds these into the plan (v3) at the start of phase B, writes each as a failing-first test where it is a test, and the first sub-step review (Opus + Terra) checks them.

| # | Finding | Disposition |
|---|---|---|
| R1 | T1/O2: refill thread spins on allocation failure; `quiesce` never succeeds. | Adopted: after a failed allocation the refill thread **parks until its next wake** (the next `arm` or a data-thread take below low water); no retry loop. Test: inject persistent failure, arm, quiesce succeeds within a note-51 bound, fallback still serves the writer or the capture is not held; a mutation row that retries immediately (killed by the quiesce bound, `"kill": "bound"` with the infra marker). |
| R2 | O3: `REFILL_HIGH - free` unchecked (free 300 after a returned 300-chunk body → wrap or panic). | Adopted: `saturating_sub`; test armed take-then-rearm with free > high (the Q53 warm-reuse shape); R-S2-24 re-anchored to the saturated form. |
| R3 | T2: the pool bound contradicts reuse after a body returns. | Adopted. Rule (HD-17c reworded): the pool grows only while held + in progress + free < ⌊C/64 KiB⌋ (chunks lent to read replies excluded) and never shrinks before the Session ends; so it holds at most ⌊C/64 KiB⌋ plus the most chunks lent to replies at once. T-S2-09 and the invariant test assert this form; add refill and fallback from the returned-body state. |
| R4 | T3 / O minor: the thread-local probe misses a raw lock in the mutant. | Adopted: the writer and the announcement hook assert with a **non-blocking `try_lock` on the store's real mutex** (succeeds ⇒ not held by this thread; same mutex the mutant takes). R-S2-29 then kills without `"kill": "bound"`. |
| R5 | T4 / O minor: T-S2-36 literal `i64::MAX as u64 * 16` overflows. | Adopted: sample-to-byte conversion through the Sink with `i64::MAX` samples × channels (checked → saturated), and the saturated value passed to the store separately. |
| R6 | T5: width change contradicts the Sink contract (`lib.rs:248`). | Adopted: keep the partial boundary (T-S2-26); sc16 estimates and interleaving in a separate capture. |
| R7 | T6: over-cap request arms on acceptance. | Arming on acceptance stands (one call covering submit, Spec, SetParameter). T-S3-12 asserts the pool stays ≤ min(256, ⌊C/64 KiB⌋) and the capture is not held, at the deterministic point after the first block. |
| R8 | T7: Q53 lost the accepted comparison. | Adopted: keep note 53's verdict (the eviction/reuse workload produces no more `link_drop` gaps than the baseline, zero vs zero included) and add the cold/refill cells beside it. |
| R9 | T8: T-S3-08 does not pin the expected samples per output. | Adopted: each reply compared with independently expected samples for its requested output, plus ActionId and hash; shared-cap case kept. |
| R10 | O1: refill tests depend on thread timing. | Adopted: install the pause before `arm()`; ranges instead of exact counts where hysteresis applies (T-S2-11(d), T-S2-38); quiesce right after arming. |
| R11 | T minor: pre-touch counter is evidence of the increment, not the touch. | Accepted as a limit, stated in T-S2-13; the Q53 cold-pool cell is the observable check. No further mechanism. |
| R12 | T minor: OQ1 baseline cannot reach an equal pool. | Adopted: the baseline arms a pool of the same size without capture records (fill and drain through the seam); report tombstones separately. |
| R13 | Remaining minors (T: drop/join inside `bounded`, EA-5a `*Test:*` on its own line, seam exposure stated accurately; O: R-S3-14/15 anchors, `quiesce` timeout with the infra marker, R-S2-25 drop inside `bounded`, T-S3-07 multi-slice body, EA-13/EA-7 line length — split rules, T-S3-03 never-held needs a capture that does not fit, T-S3-04 expects 3 chunks, HD-17d vs `Taken::drop`, T-S3-13 advance before `read`, "pending the owner" → owner confirmed 2026-12-03, data-thread wake row). | All adopted. |

---- review-s2-dispositions.md

# #73 S2 sub-step review dispositions (Opus review-s2-opus.md "O", Terra review-s2-terra.md "T"); decided by the orchestrator

| # | Finding | Disposition |
|---|---|---|
| F1 | T1 (major): a wake is lost when `arm()` lands between the refill thread's failed allocation and its park; it records the new sequence and sleeps. | Fix: the thread records the wake sequence it saw **before** allocating and parks only if it is unchanged; deterministic test (seam pauses the thread after the failed allocation, a second `arm`, the thread retries). Mutation row: park on the current sequence. |
| F2 | T2 (major) + O note: refill spawn failure silently discarded; a thread starts with every store, used or not. | Fix: the refill thread starts **lazily at the first `arm`**. If the spawn fails, the store records it (a counter/flag readable through the `test-support` accessor) and runs on data-thread fallback, never a refusal and never a different record. Tested through the seam (spawn failure injected). HD-17c says so in one sentence. |
| F3 | T3 (major) + O M1 (major): the lock probe can hang (hook calls blocking `peek` before asserting) and costs minutes under load (100 000 yields when this thread holds the lock). | Fix: assert the probe result before any blocking call; `is_unlocked` answers from one `try_lock` when this thread holds the lock (track ownership in the seam's guard) and retries another thread's brief hold at most ~1 000 times. Rerun the binary under load (e.g. 2 CPUs, 4 busy threads, `taskset`) and report its time; kill load processes by PID. |
| F4 | T4/O2: `Taken::drop` can grow the free list under the lock (HD-17d says no allocator call). | Fix: reserve the free list's capacity when the pool grows (outside the lock or at growth), so return never reallocates; a debug assertion or test on capacity. |
| F5 | T5/O1: chunks made before a late allocation failure are not counted in `fallback_allocs`. | Fix and assert the count in the late-failure fixture. |
| F6 | O3: the not-held refusal for (b) reports the in-progress total, not this capture's own charge. | Fix: state this capture's own rounded charge (owner-confirmed wording). Whether the user text should also name the in-progress total is decided at S3 with the `not_held` texts (owner item if added). |
| F7 | T6/O4: planned rows missing or changed. | R-S2-15 (a body in hand is reused) and R-S2-54 (late-failure record) added. R-S2-11 retargeted to the production allocation path. R-S2-06 (reservation at `begin`) and R-S2-53 (same mechanism as N73S2-29): not added — record the reason in the plan's row table. |
| F8 | T7: T-S2-28 over-cap width case lacks hash/continuity; T-S2-40 lacks the full record comparison. | Fix. |
| F9 | O5: po_11 exempts all seven patterns in refill.rs, reason names only the thread; seam.rs has a timed wait. | Keep the file exemption (refill.rs must stay small); reword the reason to "the refill thread; this file reads no clock and holds no map". seam.rs is `test-support` only — note it in the same comment. |
| F10 | O6: plan/phase2/00-overview.md:144 names ezsdr-server as the only self dev-dependency. | Fix the line. |
| F11 | O7: tombstones of evicted/never-held captures grow without bound and are not in the cap. | No change in S2: OQ1's measurement (S3) gives the per-capture growth; KL-52 states it. Noted for KL-52. |
| — | O notes: a started capture whose Sink never stops stays in progress (harmless: store lives with the Run); a memory request without a store is refused before `start_front`. | No change. |

---- recheck-s2-dispositions.md

# #73 S2 re-check dispositions (recheck-s2-terra.md "T", recheck-s2-opus.md "O"); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| G1 | T1 (major): the hd_16 hook probes while the refill thread may hold the store lock → load-dependent false failure; ownership tracked only for `hold_lock()`. O note: same risk, measured 150/150. | Fix: the hd_16 test (and any Sink-level probe test) calls `inject_spawn_failure()` so no refill thread exists and the probe is deterministic (O's suggestion). A real same-thread regression still fails after ≤ 1 000 yields — accepted (bounded, cheap). |
| G2 | T4: the probe's ownership flag is thread-wide, not per store. | Fix: key it by store (e.g. the Core's address). |
| G3 | T2/O1: N73S2-11 still mutates the test seam; the production `try_reserve_exact(..).ok()?` has no row and cannot fail without exhausting memory. | Rename the row to what it mutates (the seam check) and record in the plan's row table that the production allocation failure has no row (unreachable without OOM; the seam stands in). |
| G4 | T3/O note: row 63's and 69's names overstate their mutants. | Rename to what each mutant does. |
| G5 | O2: `arm`'s doc comment says it never blocks/allocates; since F2 the first call starts a thread. | Fix the comment. |
| — | O notes: row 66 relies on Vec growth; spurious condvar wake; a failed start is not retried (S3/KL-52). | No change; the start-failure report goes to S3/KL-52. |

---- review-s3-dispositions.md

# #73 S3 sub-step review dispositions (Opus review-s3-opus.md "O", Terra review-s3-terra.md "T"); decided by the orchestrator
No production defect found by either reviewer.
| # | Finding | Disposition |
|---|---|---|
| H1 | O-M1: row N73S3-06 does not compile (non-exhaustive match). | Fix with O's `old2`/`new2` (swap the arms); `ea_13_an_evicted_capture_is_not_held` kills it. |
| H2 | O-M2: the transport-failure test can read the throwaway Session's Manifest (directory order on ext4/overlay). | Fix: `session_clock` gets its own TempDir; the test names the Session directory it expects. |
| H3 | T-M2/O-M3: lock probes in GateWrite run while the refill thread lives (same mechanism as S2 G1). | Fix: `inject_spawn_failure()` right after connect in those tests. |
| H4 | T-M1: OQ1 baseline is not equal-pool; the unread case never evicts, so no tombstone cost is measured. | Fix: baseline arms and fills/drains an equal pool without records (seam); the tombstone case uses a cap small enough that captures are evicted; report pool, held bodies and records separately. Rerun and report numbers (still an ignored test, not an oracle). |
| H5 | T minor: `Gated::finish` joins unbounded; direct `announced_for` waits in paced tests. | Fix: note-51 bounded waits with the infra marker. |
| H6 | T/O-m1: EA-13 still says only `file://` is served; EA-13a overstates first-read success; "one write per chunk" stronger than `write_all`. | Fix the text. |
| H7 | T: fresh-Session test does not show different bytes; no valid `u64::MAX` `capture_memory` case. | Fix: different seed/pattern in the second Session, assert different bytes; add the valid `u64::MAX` connect. |
| H8 | O-m2: paced test checks only the kind for evicted captures. | Fix: assert the eviction text. |
| H9 | O-m3: `FailingWriter` fails on any 800-byte write. | Fix: fail on the first body write (count reply-header writes or gate on the body phase). |
| H10 | O-m4: comment cites nonexistent EA-10c. | Fix. |
| H11 | O-m5: store argument in EA-7b instead of the planned EA-7e. | Fix if it is a move of text only; otherwise keep EA-7b and say why. KL-52 is the orchestrator's at landing. |

---- recheck-s3-dispositions.md

# #73 S3 re-check dispositions (recheck-s3-terra.md "T", recheck-s3-opus.md "O"); decided by the orchestrator
H1–H3, H5–H11 closed by both. Minor-only after this; no further re-check.
| # | Finding | Disposition |
|---|---|---|
| J1 | T major: OQ1 pool settling by two equal samples 50 ms apart is timing-dependent; arms not checked equal. | Fix: wait with the store's bounded `quiesce` seam; print and assert equal pool counts in both arms before reading RSS; rerun once and report. (Ignored test, not a gate oracle; the figures feed KL-52.) |
| J2 | O m1: two-recorder test runs two Sessions in one 10 s bound (6.1 s idle). | Fix: one bound per Session part. |
| J3 | O n1: baseline advances no Run time. | Fix if cheap: advance the baseline's Run by the same time with no captures; else state it in the test's printout. |
| J4 | O n2: deltas include allocator retention (upper bounds). | Print it as an upper bound; KL-52 says "about, at most". |

---- sol-code-dispositions.md

# #73 S2+S3 — Sol code review dispositions (sol-code.md); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| K1 | major: `finish(A)` twice removes the held entry before checking state; A becomes `Gone`, the next eviction indexes the missing A and panics. | Fix: check the state before any removal; a second `finish` of a completed key changes nothing (or is refused, whichever matches `begin`/`take` duplicates). Failing-first test: begin/append/finish/finish, then `take(A)` serves A's bytes; then begin(B)/append(B) does not panic. Row. |
| K2 | major: a `take` that frees room below the low mark sends no wake; refill sleeps and the next append allocates under the mutex. | Fix: wake refill when a take (and a reply's chunk return) leaves free < low mark and growth is allowed. Test with `quiesce` and the allocation counters (no data-thread fallback allocation in Sol's sequence: arm, A at the cap, quiesce, take A holding the reply, quiesce, append B → fallback count unchanged). Row. |
| K3 | minor: refill re-checks only the cap at publication, so it can publish past the high mark after a concurrent return. | Fix: recheck the high mark (and the cap) at publication; drop the chunk otherwise. Test if the seam allows a deterministic pause before publication; else say why not. |
| K4 | minor: `FailingWriter` returns Err in the same call that consumed 300 bytes (breaks `Write`). | Fix: `Ok(n)` first, `Err` on the next call; do not assume the first slice is ≥ 300 bytes. |
| K5 | minor: the fresh-Session test does not exercise the same-URI case. | Fix: both Sessions run the same Action sequence with different waveforms; assert equal URIs, different hashes, and that the second Session refuses the URI before its own announcement. |
| K6 | minor: HD-17a2 overstates no-eviction; EA-14 should cite EA-7e. | Fix the text: the failing append evicts nothing (earlier appends' evictions stand); EA-14 cites EA-7e. |
| K7 | minor: KL-52 names a FakeDevice Session (it is the MockRadio simulation profile); pool high-water can persist until Session end; two-channel figures not in the records. | Orchestrator edits KL-52. Implementer reruns the ignored OQ1 measurement (1 and 2 channels) and saves the full output to oq1.txt. |
| K8 | note: `append` uses `free.split_off` (a temporary vector under the data-path lock). | Fix if small: reserve in the destination before committing eviction and move pointers directly. |
Two majors in a concurrency step: Opus + Terra re-check the fixes and the sequences beside them.

---- recheck-code-dispositions.md

# #73 fix round re-check dispositions (recheck-code-terra.md "T", recheck-code-opus.md "O"); decided by the orchestrator
Both: no major; K1–K7 closed; K2's deviation (wake on take only) agreed. No further re-check.
| # | Finding | Disposition |
|---|---|---|
| L1 | O m1: HD-17a1 and HD-17a2 state the failing-append rule twice; HD-17a2's clause hard to parse. | Fixed by the orchestrator: HD-17a2 cites HD-17a1. |
| L2 | T m / O n2: K8 partly closed (`extend` may grow the pointer Vec under the lock). | Accepted: amortised, pointer-sized; a writer with no free chunk already allocates under the same lock by design (HD-17c). |
| L3 | O n3: a discarded refill chunk is freed under the store lock. | Accepted: one 64 KiB free on a rare path; HD-17d's rule covers a body's drop only. |
| L4 | O n4: second completion of an evicted / not-held key untested. | Accepted: same branch as the tested keys. |
| L5 | O n5: `begin` on a taken key reopens it (pre-existing, unreachable: ActionIds unique per output, no store for child Runs). | Recorded; no change. |
