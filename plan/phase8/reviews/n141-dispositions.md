# #141 step 2 — reviews and dispositions (orchestrator, 2026-12-08)

The step: in a device-paced class a capture Sink's `step` receives at most `N = max(16, ceil(capacity / 512))` blocks (HD-11), so one Sink over budget no longer holds KC-46's data thread and starves the Sinks after it. Step 1 (049ad333: `interleave` in one copy, SigMF indices in one pass) landed before it; analysis and the KL-5 premise in the lane's records. Brief: [n141-brief.md](n141-brief.md). Test plan (rev 2): [n141-test-plan.md](n141-test-plan.md). Gate: [n141-gate.json](n141-gate.json).

## Counts

| Round | Reviewer | Verdict | Major | Minor |
|---|---|---|---|---|
| test plan | Sol 6.2 | changes needed | 4 | 6 + Q1–Q4 |
| test plan re-check | Opus (high) | ready | 0 | 9 |
| code | Sol 6.2 | FAIL | 1 | 5 |
| code | Gemini 4 Neon | FAIL | 1 | 5 |
| fix round 1 re-check | Opus (high) | FAIL | 1 (M1′) | 2 |
| fix round 1 re-check | Gemini 4 Neon | FAIL | 2 | 4 |
| fix round 2 re-check | Opus (high) | FAIL | 1 (a row) | 3 |
| fix round 2 re-check | Gemini 4 Neon | FAIL | 1 (the same row) | 3 |

Mechanisms: the code review's Neon M1 and both fix-round-1 majors are one `mech:pending-provenance-collapsed` (a targeted `Stop` takes the link's DropCarry, which clears the carry of every queued block, while the bound left blocks queued for a later capture); recorded in [failure-mechanisms.md](../../maintenance/failure-mechanisms.md). Fix round 1's `drain_all` flag closed the later-step path but not the same-step one and made the Stop's step unbounded under a live producer; fix round 2 replaced it with the discard below. The other findings are a missing test, a stale copy or text (no mechanism).

## Test plan (Sol)
All majors and minors adopted. Decided by the orchestrator:
- **Q1, the cleaning round's cap.** No KL, no Kernel hook: N scales with the feed's declared capacity, so after the join a Sink drains its link in at most 513 rounds, under `STEP_ROUND_CAP` (1 000), whatever the capacity. Rejected: a drain hook RS-6 selects (a Kernel trait change for one Sink), raising the global cap, a KL entry, inferring "cleanup" from a repeated `until`.
- **Q2.** A request right after a targeted `Stop` may start on an older queued block: HD-10's untimed rule already allows any queued block up to the link's depth. Superseded by fix round 2 (below).
- **Store eviction order under overload.** Which capture a shared store evicts can change when two Sinks interleave; pinned under HD-17's oldest-first rule.
- **Q3/Q4.** A deterministic model for the overlap (the real overlap is measured at the bench); `N` a private constant; no latency or eviction-count claims.
- **Capacity ≥ 32 768** gives N ≥ 64, so the anti-starvation effect is for small capacities (the shipped feeds are 64); stated in HD-11's Changes row.

## Code (Sol, Neon) and fix rounds
- **Sol M1 — an Executor that keeps publishing in the cleaning rounds: accepted, not fixed** (decided by the orchestrator). The bounded Sink lags the last publication by at most `ceil(capacity / N) − 1` rounds (3 at capacity 64), so a component already within that many rounds of `STEP_ROUND_CAP` reaches `STEP_LIVELOCK` where it did not. Such a component is one input away from the same failure today, and every shipped component drains its input in one step; a "cleaning round" signal would add a Kernel concept for this edge. HD-11's Changes row states it and qualifies the 513 rounds as a fixed backlog.
- **Neon M1, Opus M1′, Neon M1/M2 (fix round 1) — adopted, fixed.** In the step that handles a targeted `Stop` which finished a recording capture, right after `take_drop_carry`, the Sink receives and discards queued blocks until the link is empty or `capacity` are discarded, in every class. Decided by the orchestrator: **a request after a targeted `Stop` records no block queued before the `Stop`**, in the same step as in a later one; in Simulation a request handled in the Stop's own step used to record those blocks with their carries stripped (wrong gap causes). Tests failed first on the earlier code: `hd_11_a_targeted_stop_leaves_no_queued_block_without_its_carry`, `hd_11_a_request_in_the_stops_own_step_records_no_block_queued_before_the_stop` (Hardware and Simulation), `hd_11_a_targeted_stop_discards_at_most_the_capacity_under_a_live_producer`.
- **Sol minors 2–6, Neon m1–m5: adopted** (HD-11 Changes row without host-time or anti-starvation guarantees; KC-46 example and a design/06 Changes row; S6 carries on the first block of a later step and stored bytes compared; S5c reads the file and the whole continuity record, every receive before `Sink::stop`, the abort leg's prefix and trailing carry; S8 one ordered log of Action receives and events; S3's hooks without a leak; S9 `Peek::Evicted` and one artifact and announcement each; S5a counts the quiet round). Neon m1 (the `#[path]` include of the Kernel's test support in `rs6_drain.rs`) **rejected**: Sol found it acceptable with precedent (`crates/ezsdr-acceptance/tests/parity.rs`), kept with a comment naming the dependency.
- **Fix round 2 re-checks (Opus, Neon), adopted and fixed by the orchestrator:** row N141S2-2's replacement named a deleted local (it did not compile); HD-11 now states the Stop's discard in its class-independent clause and its Changes row says Simulation changed; a test name (`…_starts_after_the_queued_blocks`) and S8's §7 row reworded. Rejected: Neon m2 (S4d's request does not reach block 66 in Hardware: its first assertion already fails on the old code), Opus minor 2 (the two new tests are named in HD-11's §7 rows, not its `*Test:*` line, which `rules.py` caps at 1 500 characters).

## Mutation
Impact rows before the code review 4701/4702 (G09, a known survivor); fix rows 132 (fix round 1), 131/132 then 2/2 (fix round 2, N141S2-2 corrected). The gate's full lists are in [n141-gate.json](n141-gate.json).
