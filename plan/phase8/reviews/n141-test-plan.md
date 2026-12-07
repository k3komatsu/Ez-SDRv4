# #141 step 2: test plan, a capture Sink's step takes a bounded number of blocks in the device-paced classes (2026-12-08)

Status: plan only, no code written. Tree read at `main` 049ad333. Premises are VERIFIED (read at path:line) or INFERRED.

## 0. Design in one paragraph, and N (rev 2: Sol Q1, Q4, minor "premises")

- `CaptureSink` keeps one new field `step_blocks: Option<usize>`, assigned **unconditionally** in `prepare` (so no stale value across Runs and no `cleanup` reset row): `None` for a stepped class, `Some(step_blocks_for(request.feed.capacity))` when `ctx.class.device_paced()` (`module_api.rs:189`). `prepare` already deserializes the whole `OutputReq`, so `request.feed.capacity` (`spec.rs:673`, `u32`, `SinkFeed`) is read there with no Kernel change (rev 2: Sol minor, P8 corrected: `AttachedPort` has no capacity, but `OutputReq` does; VERIFIED `sink-capture/src/lib.rs:466`, `spec.rs:715-723`).
- `step` (`lib.rs:520-536`) drains Actions as now, then receives blocks until the link is empty (`None`) or until `step_blocks` blocks were received (`Some`). `progressed` stays "a block received or an Action handled".
- **The bound is a pure function `step_blocks_for(capacity: u32) -> usize = max(16, ceil(capacity / 512))`** (rev 2: Sol major 1 / orchestrator Q1). 16 and 512 are private consts of the crate; not a profile key; no Kernel hook; no KL entry.

**Why 16 (INFERRED for the real binary; analysis.md §1), kept for every capacity <= 8 192.** One block is about 10 µs at 200 MS/s, so 16 blocks is about 160 µs of Sink work, a quarter of the 640 µs a capacity-64 link holds: while Sink A takes one step, Sink B's link loses at most about 16 blocks, never its whole content (N = 64 would let one step evict a whole second link: the #141 symptom at step granularity). Per-pass overhead (`shared.now()`, the sort in `paced.rs:110-117`, `drain_and_react` `stepping.rs:228-240`) is INFERRED at 1-3 µs, about 1 % over 16 blocks. (rev 2: Sol Q4) The earlier claims "at most 16 evictions" and "Action latency about 0.2 ms" are **removed**: at the plan's own 17 µs per cf32 block about 27 producer blocks arrive during 16 blocks, and Action handling, metadata finalisation and the collector add work; a block count alone does not guarantee KC-21a's 5 s deadline (S8 pins the sweep order, not a time).

**Round arithmetic (rev 2: Sol major 1; VERIFIED path:line).** `step_until_quiescent` loops `for round in 1..=STEP_ROUND_CAP` (`module_api.rs:1252`, const 1 000 at `:1231`), returns `Ok(round)` at the first round in which no instance progressed (`:1262-1270`) and otherwise falls through to `STEP_LIVELOCK` (`:1279-1294`). The orderly device-paced drain is exactly this loop (`stepping.rs:404`, `round(.., cleaning=true)`). After the join no producer runs, so the link holds at most `capacity` blocks (drop-class policy, SC-21; `HostLink::new(policy, capacity)` `link-host/src/lib.rs:70`). A Sink taking N per round needs `ceil(Q/N)` progressing rounds plus one quiescent round, Q <= C. With N = max(16, ceil(C/512)): N >= C/512, so `ceil(Q/N) <= ceil(C/N) <= 512` and the drain needs **at most 513 rounds for a fixed backlog (no publication after the join)**, whatever C (u32::MAX included), under the 1 000 cap, with 487 rounds left for an Executor-to-Sink chain (each chained instance adds a small constant, INFERRED, and the cap is per round of all instances, not per Sink, so two Sinks drain in the same rounds). At C <= 8 192, N = 16 and `ceil(C/16) <= 512` as well. Examples: C = 64 -> 4 + 1 = 5 rounds; C = 20 000 -> N = 40, Q = 20 000 -> 500 + 1 = 501 rounds; with a fixed N = 16 the same Q needs 1 251 rounds (livelock), and Sol's 16 001 backlog needs 1 001 (livelock; 15 984 is the largest Q that fits). The rule is tested as an inequality over a capacity grid (S5a), not only at examples.
- Not measured: the real per-pass overhead. The bench rules say a value fixed from bench data states its conditions; N is a design bound, not a bench value, so no sweep is required, but the next bench (analysis.md §4) records pass counts.

## 1. Premises

| # | Premise | Grade | Evidence |
|---|---|---|---|
| P1 | The data thread re-passes at once when any instance progressed; parks 200 µs only when none did | VERIFIED | `coordinator/paced.rs:73-97`, `:22` |
| P2 | One pass steps every Executor and Sink once in (role rank, id) order | VERIFIED | `paced.rs:108-131` |
| P3 | `CaptureSink::step` today: Actions to empty, then blocks to empty; `progressed` set by either | VERIFIED | `sink-capture/src/lib.rs:520-536` |
| P4 | The Sink reads the class only through `PrepareContext.class`; a test sets it by assigning the public field | VERIFIED | `module_api.rs:1005,1035-1050`; `tests/sink_capture.rs:229-241` |
| P5 | MA-20: a stepped class consumes every input at or before `until`; a device-paced step consumes what it can, input it leaves stays in its link, and it returns within the host budget | VERIFIED | `design/05-module-api.md:210` |
| P6 | (rev 2: Sol minor) In a device-paced Run the normal orderly path is: RS-6 step 3 joins the data thread, then under `orderly` runs `round(.., cleaning=true)` = `step_until_quiescent` over every un-cleaned Executor and Sink at the current instant, before `Sink::stop`. It is **subject to** the join succeeding (`stepping.rs:384-390`), the abandoned-slot guard (`:115` area, KC-39 `ending.rs:~428`), the `closing`/`drained` guards (`:387-394,396-398`) and, for the Simulation-style drain only, the wakeup interruption; under `abort`, no drain (`:395-397`) | VERIFIED | `stepping.rs:379-405`, `ending.rs:404`, `design/04-run-and-session.md:144` |
| P7 | `step_until_quiescent` stops at the first round with no progress, at most `STEP_ROUND_CAP` = 1 000 rounds; beyond that it emits `STEP_LIVELOCK` (fatal, abort) and returns Err | VERIFIED | `module_api.rs:1231,1248-1294` |
| P8 | (rev 2: Sol Q1; replaces the old P8) With a bound of N the orderly drain of a link holding Q blocks takes `ceil(Q/N)+1` rounds; Q <= capacity (no producer after the join). The Sink knows the capacity at `prepare` (`OutputReq.feed.capacity`, `u32` >= 1: SB-17, `plan/links.rs:94-95`); N = max(16, ceil(C/512)) makes the drain at most 513 rounds for a fixed backlog (no publication after the join); an Executor that keeps publishing in the cleaning rounds lags by up to ceil(C/N) rounds (4 at capacity 64) and a component already within that many rounds of STEP_ROUND_CAP reaches STEP_LIVELOCK (Sol M1 of the code review: accepted, not fixed, decided by the orchestrator 2026-12-08; every shipped component drains its input in one step). Under the default policy a `STEP_LIVELOCK` at the cleaning round would not fail the Run by itself: the client-stop reason survives, the policy stop can appear in `termination.also`, and cleanup escalates to abort (`ending.rs:226-238`); an unread tail is not counted by `drops()` | VERIFIED code; the 513 bound is arithmetic on P6/P7 | `module_api.rs:1252`, `ending.rs:226-238`, `spec.rs:673`, `design/02-stream-contract.md:86` |
| P9 | A request or Stop handled first in a step acts on blocks already queued in the link, today and after: a request without `at` starts at the first block `step` then receives, which can be older than the Action. The bound changes which queued blocks are still there, not the rule (HD-10 "the next delivered sample") | VERIFIED | `lib.rs:213-223,250-300` |
| P10 | A Stop for the Sink takes the link's whole drop carry, queued blocks' carries included (`take_drop_carry`), as the finished capture's trailing carry, and clears its queue (queued but unstarted requests are rejected by ActionId); blocks received after it with no capture queued are consumed and discarded with an empty carry | VERIFIED | `lib.rs:205-237,251-253`; `tests/sink_capture.rs:98-106`; `link-host/src/lib.rs:131`; `link.rs:128-131` |
| P11 | In an orderly end `stop` is called after the drain; `stop` itself reads no link block | VERIFIED | `lib.rs:538-545`, `ending.rs:379-400`, MA-7 `design/05-module-api.md:148` |
| P12 | (rev 2: Sol minor) `ExecutionClass::device_paced()` is true for HardwareInLoop and Hardware only. That classifies the enum; **a supported Run** never has RealtimeEmulation: KC-2 rejects it at plan (`coordinator/pipeline.rs:317-320`), so the RealtimeEmulation row of S2 pins the classification, not a reachable Run | VERIFIED | `module_api.rs:189-191`, `pipeline.rs:317` |
| P13 | The Sink's tests all run the Simulation class today (the Rig uses `PrepareContext::testing`); device-paced Sinks run in `ezsdr-radio-uhd` FakeDevice tests and server Runs | VERIFIED | `tests/sink_capture.rs:229-241,268-280`; `radio-uhd/tests/common/mod.rs:516-519` |
| P14 | The real step cost the bound relies on (16 blocks much shorter than 640 µs) | INFERRED | analysis.md §1; bench, not here |
| P15 | (rev 2: Sol minor) `HostPool::new(n)` sets bytes **per slot**, and the pool grows as needed (`fill` allocates when no slot is free or `len > slot_bytes`): it can neither run dry nor shrink K. A file request opens its file on the first recorded block (`lib.rs:341`) | VERIFIED | `ezsdr-hostmem/src/lib.rs:17-45`, `sink-capture/src/lib.rs:341` |
| P16 | (rev 2: Sol major 2) A targeted Stop finalises the recording capture from its processed prefix and rejects queued, unstarted requests by their ActionId; it consumes nothing from the link itself | VERIFIED | `lib.rs:205-237` |
| P17 | (rev 2: Sol major 3) The Kernel's acknowledgement of a submitted Action is the Sink's next `recv()` on its Action receiver; the Sink's Action sweep is `while let Some(..) = actions.recv()` at the head of `step` (`lib.rs:521`); the test queue only pops (`tests/sink_capture.rs:113-120`) and must be given a recording seam | VERIFIED | `coordinator/state.rs:70`, `lib.rs:521-526`, `tests/sink_capture.rs:113` |
| P18 | (rev 2: Sol major 4) A shared store appends chunk by chunk and evicts the oldest capture when its capacity is exceeded (HD-17's oldest-first rule), so which capture a shared store holds can depend on the order two Sinks' appends interleave, with zero link drops | VERIFIED | `sink-capture/src/store.rs:382`, `design/10-host-data-path.md:72` |

## 2. Test shape

New tests in `crates/ezsdr-sink-capture/tests/sink_capture.rs` (unit level; the existing `Rig` and `TestLink`), the pure-function test in `crates/ezsdr-sink-capture/src/lib.rs`'s `#[cfg(test)]`, and **one Run-level test file** `crates/ezsdr-sink-capture/tests/rs6_drain.rs` (S5c; real coordinator, real `CaptureSink` and `HostLink`). No wall-clock oracle, no sleeps (MA-20; `mech:wall-clock-test-oracle`): every assertion counts blocks, bytes, steps or rounds; the Run-level test waits only for conditions with an expiry of at least 3 s that a right run never reaches (kernel test rule, `device_paced.rs:1-5`).

Helpers to add:
- `Rig::paced(name, params, capacity, class)`: like `Rig::with_link` but `Environment::context` assigns `ctx.class` (a `class` field on `Environment`, default Simulation), and the request's `feed.capacity` is the `capacity` argument, so `prepare` derives N from it as production does. (rev 2: Sol Q1.)
- `Rig::publish_n(count, carry_every)`: `push_ramp` for `count` consecutive blocks of L = 100 samples (ticks `i*L`); `carry_every` puts a nonzero `DropCarry` on every k-th block so carry attribution is observable. (rev 2: Sol S6 scenario.) Pool: `HostPool::new` takes **bytes per slot** and grows (P15), so the old "pool must cover capacity + N" assertion is dropped; large backlogs use a small block (L = 8 samples) so memory stays small. (rev 2: Sol minor "fixtures".)
- `CountingLink`: wraps `TestLink`, counts `receive()` calls that returned `Some`, exposes `queued()` and `front_tick()` (the tick of the first block left). "The step took exactly N" is observed by the count; "which block is next" by `front_tick()`.
- `unbounded_reference(blocks, carries)`: runs the same blocks through a Simulation-class Rig in one step and returns the artifacts; S1, S4, S5, S6 compare with it, so "unchanged" is checked against the real unbounded path.
- `RecordingActions` (rev 2: Sol major 3): the test Action queue gets a log of `recv()` calls (call index, whether it returned an Action, and the number of `receive()` calls on the link so far), so a test can observe the order "Action sweep, then blocks" inside one `step`, and whether a later sweep happened before block N+1.
- The expected N in assertions is a **literal 16 / 40 in the test** (`const EXPECT_N: usize = 16`), never `step_blocks_for(..)` or the production constant, so a changed constant fails a test. (rev 2: Sol minor "tighten".)

Test names `hd_11_*` follow the existing prefix so `rules.py` can match them to the HD-11 *Test* line.

## 3. Sequences

### S1. Device-paced, K > N blocks, no overload: N per step, then the rest, identical record

Test `hd_11_a_device_paced_step_takes_at_most_n_blocks_and_the_capture_equals_the_unbounded_one` (unit, `Rig::paced`, capacity 64 so N = 16, `CountingLink`). Parameterised rows: class in {HardwareInLoop, **Hardware**} (rev 2: Sol scenario 2), K in {15, 16, **17**, 53} (rev 2: Sol minor "K = N+1": K = N alone does not tell `>=` from `>`; K = N+1 does).
- Setup: a file request of n = K·L samples, K blocks queued, a nonzero carry on every 5th block.
- Steps: `step()` until `progressed == false`, recording cumulative `received` and the flag.
- Asserts:
  1. K = 53: step 1 received exactly 16, progressed true; step 2 32; step 3 48; step 4 53, progressed true; step 5 53, false. K = 17: step 1 16, step 2 17 true, step 3 false. K = 16: step 1 16, step 2 false. K = 15: step 1 15, step 2 false.
  2. After the capture ends the artifact (bytes, hash, `size_bytes`, `ContinuityMap` equality including each `link_drop` gap and the trailing carry, `partial`) equals `unbounded_reference` of the same blocks and carries. This covers "no block lost, none reordered".
  3. `link.drops()` is 0 and the SigMF metadata equals the reference's.
- **Idle-queue case** (rev 2: Sol scenario 2): no request at all, 40 blocks queued, one step: `received == 16` and `front_tick() == 16·L` (the first block left for the next call); a second step: `received == 32`, `front_tick() == 32·L`. This pins "the bound applies when no capture is active" and that blocks are taken in order, with no capture state to hide it.
- Wrong behaviours: bound ignored (step 1 receives 53); `>` for `>=` (K = 17: step 1 receives 17); a block taken then dropped at the bound (hash differs); the last partial batch not counted as progress (step 4 false); the carry lost at a batch boundary (the trailing/`link_drop` gaps differ from the reference).

### S2. Simulation (and the RealtimeEmulation classification): one step takes every queued block

Test `hd_11_a_stepped_class_takes_every_queued_block_in_one_step` (unit; class Simulation, and class RealtimeEmulation set on the context directly).
- Setup: 80 blocks queued; one step. Asserts: `received == 80`, `queued() == 0`, step 2 `progressed == false`; bytes equal the reference.
- Wrong behaviours: the bound applied whatever the class (received 16: M3); `device_paced()` replaced by "class != Simulation" (RealtimeEmulation row). Per P12 the RealtimeEmulation row pins the enum's classification, not a reachable Run (KC-2).
- A second leg re-`prepare`s one Sink first device-paced then Simulation and expects 80 received: `step_blocks` is assigned unconditionally, so the old stale-class row M8 is dropped (rev 2: Sol minor).
- The existing `hd_10_*` tests (Simulation, many blocks per step) keep passing; they are not the pin.

### S3. Two Sinks over budget share the loss (the #141 symptom), no wall clock

Test `hd_11_two_over_budget_sinks_record_overlapping_spans` (unit; two `Rig::paced` instances, a pump), **seeded and with a first-pass oracle** (rev 2: Sol minor "S3 needs a seed and a first-pass oracle").
- Fixture `PumpedPair`: both links are **pre-filled with 64 seed blocks** (indices 0..63); each successful `receive()` on either link publishes p = 2 new blocks to BOTH links, until T = 4 000 blocks per link were produced in total; then none. Loop under test (the model of KC-46's pass, written once): `loop { for sink in [A, B] { progressed |= sink.step() } if !progressed { break } }`.
- Both Sinks hold a request of n = T·L samples starting at the first block.
- **First-pass asserts** (before running the loop on): after A's first `step` of pass 1, `A.received == 16` and `A.queued() > 0`; after B's first `step`, `B.received == 16`, so B received a block while A still has queued data. Derived value: A's 16 receives publish 32 blocks to B's link; the 64-block link then holds indices 32..95, so **B's first recorded block is index 32** (`front_tick == 32·L` before B's step; the implementer re-derives it from the pump order before fixing the number). With an unbounded or 64-block step A empties its link in pass 1 (`A.received > 16`): the assertion kills the `64` constant that Sol showed survives the span ratio.
- Asserts after the loop and `stop(Orderly)` of both:
  1. Each capture's first tick is within the first 100 blocks.
  2. Span overlap: `overlap(A, B) / min(span(A), span(B)) >= 0.9` and neither span lies inside the other's first 10 %. (Sol: unbounded A can give B the last 64 blocks, ratio 1.0 on an inclusion; so the first-pass oracle, not the ratio alone, carries the kill.)
  3. Shared loss: `min(da, db) / max(da, db) >= 0.5`, each capture recorded at least `0.25·T·L` samples.
  4. **Conservation with carry attribution** (rev 2: Sol minor): for each capture, recorded samples + total `link_drop` gap length = end - first, **and** the `link_drop` total equals the fixture's own ledger of evicted ticks inside that capture's span (the TestLink records each evicted block), so a lost carry cannot hide behind a timestamp jump.
- Wrong behaviours: the unbounded drain (first-pass assertion fails; B's first tick is near T·L; overlap ≈ 0); a bound that drops the rest of the link (assertion 4); N = 64 (first-pass `A.received == 16` fails).
- Determinism: no thread; same inputs, same drop counts; parameters stated in the test (p = 2, T = 4 000, link 64, seed 64).

### S4. Actions during a backlog; a Stop with blocks still queued

(a) `hd_11_an_action_is_handled_before_blocks_in_a_step_with_a_backlog` (unit, `CountingLink`, `RecordingActions`): 48 blocks queued, no capture; push a request (n = 16·L, no `at`); `step()` once.
- Asserts: step 1 received 16 exactly; the `RecordingActions` log shows the Action sweep (the `recv()` returning the Action, then the `recv()` returning None) **before** link receive #1; the capture started at the first queued block's tick and, after steps 2-3, finished with exactly 16·L samples, the other 32 blocks consumed and discarded. Wrong behaviours: Actions after blocks (log order; capture starts in step 2).

(b) `hd_11_a_stop_then_a_request_with_a_backlog_follows_the_queued_blocks` (rev 2: Sol major 2; the old S4b and its "drain to quiescence before C" are replaced). Unit, `CountingLink`, nonzero carry on queued blocks, `RecordingActions`.
- Setup: capture A (n = 100·L) recording after an earlier step; an unstarted request B queued in the Sink; **17 blocks queued**; a pending drop carry on the link; dispatch a targeted `Stop {output}`.
- Step 1 (one call only; **no `Sink::stop`, no further step**): asserts read the events and artifacts straight after it: (i) A finalised `partial: true` from its processed prefix, with the link's whole carry (queued blocks' carries included) as its trailing carry (equals the reference sequence's ContinuityMap); (ii) B rejected by **its ActionId** (the `REQUEST_REJECTED` answer routed to that id, via the `RouteSink`-style recorder); (iii) `received == 16`, `queued() == 1`, `front_tick == 16·L`.
- Then dispatch C (request n = L, no `at`), publish **no** block, and `step()` once: C starts on **block 17** and finishes with first tick `16·L`, one block, no further data. (Under the old full-drain sequence block 17 was already discarded, C would get nothing; this pins Q2's accepted change, orchestrator Q2: a request right after a targeted Stop may start on an older queued block; HD-10's untimed rule already allows it, the bound only changes which queued blocks remain.)
- Wrong behaviours: finishing A with queued blocks added (written > prefix); losing the queued blocks' carry from A's trailing carry; Stop handled after blocks; B not rejected or rejected under another id; C not starting (a drain of the whole backlog inside step 1: `received == 17`).
- Listed for the owner at landing, decided by the orchestrator (not a change of meaning).

### S5. The Run's end: the final drain, the capacity-scaled bound, and the RS-6 path

**S5a. The bound is a pure function of the capacity; the round arithmetic holds** (rev 2: Sol Q1/Q4). Test `hd_11_step_blocks_for_scales_with_the_capacity_and_the_drain_fits_the_round_cap` (unit in `lib.rs` `#[cfg(test)]`, no Rig).
- `step_blocks_for(c)` for c = 0, 1, 64, 8191, 8192 -> **16**; 8193 -> **17**; 16384 -> 32; 20000 -> 40; 1 048 576 -> 2048; `u32::MAX` -> 8 388 608. (Literals in the test.)
- Inequality over a grid of capacities (every c in 1..=20 000 step 1, plus 2^k and 2^k+1 up to 2^32-1): `c.div_ceil(step_blocks_for(c)) + 1 <= STEP_ROUND_CAP` (the public const, `module_api.rs:1231`), and `<= 513` literally.
- Wrong behaviours: a constant 16 (c = 20 000 fails the inequality: 1 251 > 1 000); `/ 512` truncating instead of ceil (8193 -> 16); `/ 1024` or `/ 256` (the literals); `max` replaced by `min`; MIN 16 -> 1 or -> 64.

**S5b. A Sink drained through the real `step_until_quiescent`** (unit, public API `step_until_quiescent`, `SteppedInstance`, `SteppedRef`). Test `hd_11_the_cleanup_loop_drains_a_bounded_sink_completely`.
- Rows: capacity 64 with 64 queued -> `Ok(5)`; capacity 20 000 (N = 40, small blocks L = 8) with 20 000 queued -> `Ok(501)`, `queued() == 0`; capacity 20 000 with **16 001** queued -> `Ok(402)` (ceil(16 001/40) = 401, +1). For each: the artifact (capture requested, n large, `stop(Orderly)`) equals the reference's in bytes, hash, continuity.
- Helper detail (rev 2: Sol minor): an empty link returns `Ok(1)` on the first call, so a helper that reports false progress on call 1 shows as `Ok(1)`; the rows above never queue zero.
- Wrong behaviours: a bound that leaves the tail (queued > 0, bytes differ); `progressed` false while blocks remain (`Ok(2)`, queued 48); a constant-16 bound (the 20 000 rows return `Err` with `STEP_LIVELOCK`).
- This tests the helper, not the path RS-6 takes: that is S5c.

**S5c. Run-level: orderly end with a backlog above the old cap, and the abort leg** (rev 2: Sol major 1). New file `crates/ezsdr-sink-capture/tests/rs6_drain.rs`: a real coordinator Run (`start_spec_run` with an `Assembly`, as `radio-uhd/tests/common/mod.rs:516-540` and `kernel/tests/device_paced.rs` do), class HardwareInLoop, a test-local Provider double that publishes a stop-tail of blocks into the real `HostLink` (modelled on the kernel's `ThreadedProvider::with_stop_tail`, `kernel/tests/support/paced.rs:494,719`), the real `CaptureSink` with `feed.capacity = 20 000` and L = 8 sample blocks, and a **gate wrapper `GatedSink`** around the real Sink that, on the data thread, delegates `step` only while a gate counter allows and otherwise returns `progressed = false`; on the control thread (the RS-6 cleaning round) it always delegates. This is how the backlog is established at the join, not consumed by the data thread during Provider stop (P6 order is INFERRED to put Provider stop before the data-thread join, `stepping.rs:379-404`; the implementer confirms it and, if the order differs, the gate stays but the stop-tail moves). Thread identity uses the pattern of `RecordingSink::recording_threads` (INFERRED reusable; `device_paced.rs:155`).
- **Orderly leg**: request n larger than the data (capture not reached), stop tail of **20 000 blocks** with the gate closed (the data thread consumes none), orderly client stop. Asserts: the Manifest's termination is the client stop with **no `STEP_LIVELOCK`** event and no cleanup failure/`also` entry; the artifact has **all 20 000 blocks' bytes** (20 000·8 samples), hash and continuity equal to the Simulation reference for the same blocks, `partial: true` (n not reached), zero link drops (`HostLink::drops()` read through the Manifest's drop count). Failing-first at N = 16: 1 251 rounds, event emitted, short artifact. Backlog is at least 16 001 by construction (20 000), the value Sol gave.
- **Abort leg**: the same Run with the gate allowing exactly P = 3 data-thread blocks first (the prefix, observed as the data file holding 3 blocks, a condition wait), then closed, a 20 000-block tail, `abort`. Asserts: artifact `partial: true`, bytes exactly the 3-block prefix (no cleaning drain: a coordinator drain would add blocks), trailing carry equal to the unbounded Simulation reference's for the same sequence. Sol: an unstarted Sink on abort proves nothing, so the capture is started by the prefix.
- Wrong behaviours: orderly cleanup on a fixed N = 16 (the orderly leg fails); the coordinator draining on abort (the abort leg's bytes grow); `stop(Orderly)` doing the drain instead of the cleaning round (livelock event before `stop`).
- Cost note: a Run-level file with a gated wrapper is larger than a unit test; it is the only test that sees the path RS-6 selects. If assembly of a real Run outside the kernel crate proves unsupported by the public API, the fallback is the same Run in `ezsdr-radio-uhd`'s FakeDevice harness; reported to the orchestrator before dropping to a helper-level test.

### S6. Boundaries inside a batch: unchanged results

Test `hd_11_a_batch_boundary_does_not_change_what_a_capture_records` (unit, `Rig::paced`, N = 16; each case compared with `unbounded_reference` for bytes, hash, continuity). **Each case carries a nonzero DropCarry across the boundary and asserts its attribution** (the `link_drop` gap's start and length and the trailing carry), not only bytes and timestamps (rev 2: Sol scenario 3: a timestamp jump alone can make a `LinkDrop` gap although the carry was lost):
1. A memory capture (`Rig::with_store`) whose `n` is reached inside block 19 (second step): same bytes; `store.audit()` consistent after every step.
2. A capture whose `at` lies in the first batch (tick 13·L + 7) and one in the second (tick 19·L).
3. A capture finishing and the next request starting inside the same step: the first ends in block 14, the second starts in block 14 and runs across the boundary; **a capture ending in the last budgeted block (block 16)** with the next request starting on block 17 in step 2 (Sol scenario 3: "finish one capture and start another inside the last budgeted block"); a resume on a block that carries a gap, with a carry of 3 samples pending: the gap's attribution equals the reference's.
- Wrong behaviours: state reset at a batch boundary, carry lost at the boundary, a started flag reset by the step.

### S7. `progressed`, and the data thread never parks with input left

(a) `hd_11_progressed_is_true_while_blocks_remain_and_false_only_when_the_link_is_empty` (unit): link holds 17 blocks: step 1 true (16 received, one left), step 2 true (1 received), step 3 false. An Action only: true; neither: false. Wrong behaviours: `progressed` from "received fewer than N" or from "queue empty after the step" (separated by steps 2 and 3); the `progressed = true` after `link.receive()` removed (M6, new row: step 2 would read false).
(b) The data thread's re-pass rule is the Kernel's, pinned elsewhere (`kg_02_a_sink_that_always_progresses_does_not_livelock`; P1 `paced.rs:73-97`). The claim "a Sink with input left never parks the data thread" is (a) + P1, INFERRED at the Run level; no timing test (`mech:wall-clock-test-oracle`).

### S8. KC-21a: an Action is swept at the next step head, not a turn late

(rev 2: Sol major 3; the old S8 ("`produced < T/2+2N`") is replaced.) Test `hd_11_an_action_submitted_during_a_bounded_step_is_swept_at_the_next_step_head` (unit, `RecordingActions`, a `CountingLink` whose `receive()` runs a **scripted callback**).
- Setup: capture A recording, 48 blocks queued, a second request R not yet submitted. The link's scripted callback fires inside receive #5 of step 1 and pushes R (or a targeted Stop for A, in a second row) onto the Action queue.
- Asserts: step 1 receives exactly 16 (R does not make it take more or fewer); **before the first block of step 2** (`receive` call #17) the `RecordingActions` log shows a sweep that returned R; with the Stop row, A's `CAPTURE_WRITTEN` (partial) or R's `REQUEST_REJECTED` is observed **by ActionId straight after step 2's sweep and before its first receive** (the recorder holds the receive count at event time = 16); the log also shows the subsequent `recv()` returning None, which is the call that acknowledges the Action in the Kernel (P17, `state.rs:70`), so KC-21a's submit return point is observed, not inferred.
- Wrong behaviours: an implementation skipping the next sweep and receiving 16 blocks first (event timestamped after receive #17), then accepting R on a later pass before A finishes; Actions swept only when the link is empty.
- The Run-level 5 s deadline is not tested (it needs wall time; N alone cannot guarantee it, Sol Q4): S8 claims the order of the sweep, no latency.

### S9. Shared store: eviction order under overload, pinned (rev 2: Sol major 4)

Test `hd_11_a_shared_store_evicts_the_oldest_capture_under_the_bounded_interleaving` (unit, two paced Rigs sharing one `Rig::with_store` of 17 chunks).
- Setup: A (17-block capture, one chunk per block) and B (1-block capture), links holding the blocks, A sorts first. Step in the data thread's order.
- Asserts: with N = 16 B completes between A's turns (A takes 16, B takes its block, A takes block 17) and A's last append evicts B: the store holds A, `B` is `not_held`; the artifacts' `ArtifactRef`s are valid; zero link drops; the store audit is consistent. The test states that the unbounded drain gives the other outcome (A complete first, then B evicts A), so the pin documents the change under HD-17's existing oldest-first rule (P18) instead of hiding it. Listed for the owner at landing (decided by the orchestrator: which capture a shared store evicts can change when two Sinks interleave).
- Wrong behaviours: an eviction rule other than oldest-first; a store audit failing at the boundary.

## 4. Regressions that must stay green without change

Run, not new: `cargo test -p ezsdr-sink-capture`; `ezsdr-kernel` `device_paced.rs`; `ezsdr-radio-uhd` `fake.rs`; `ezsdr-server` tests; the Python suite touching `capture`. None needs an edit unless one relied on one step draining everything in a device-paced class: the implementer reports `grep -rn "step(" crates/*/tests` for Sink steps with a device-paced context, and FakeDevice tests asserting a capture finished within one pass.

## 5. Spec text to amend with the code

- HD-11 (`design/10-host-data-path.md:56`): replace "then receives every queued block from its link and processes it" with: in a Simulation Run it receives every queued block; in a device-paced Run it receives at most `max(16, ceil(capacity/512))` blocks (a Sink-private bound, so that the RS-6 cleaning round drains any link within `STEP_ROUND_CAP`), the blocks it leaves stay in its link under the link's policy (MA-20); `progressed` unchanged. Add the new tests to the *Test:* line and §7 table (`design/10:126-142`); the *Changes* table gets one row (2026-12-08, #141) per spec 22 DA-1, rationale there.
- KC-46 (`design/06-kernel-coordinator.md:446`): the stale example "a capture Sink hashing a finished file" (stale since #90) becomes "an Executor or Sink step that takes a bounded amount of work".
- MA-20 (`design/05-module-api.md:210`): no change; its *Test:* line may add S1/S5c.
- No KNOWN_LIMITATIONS entry, no Kernel change (decided by the orchestrator, Q1): the bound scales so the drain needs at most 513 rounds.
- HD-17 (`design/10:72`): no text change (the oldest-first rule stays); S9 pins its observable consequence.
- HD-11 citations searched (`grep -rn "HD-11"`): `design/10:56,57,71,126-142,160-170`, `plan/` records (history), `sink-capture/src/lib.rs:227,230`. Only the rule's own text is false after the change.
- `rules.py` (`--base` the commit before the change) must pass; HD-11 stays one topic in a few lines.

## 6. Mutation rows planned (hand-written, Rust token anchors, `remote_mutate.py` only)

All in `plan/maintenance/tools/mutations.json`, `crate: ezsdr-sink-capture`, `test_bin: sink_capture` (S5c rows `test_bin: rs6_drain`), ids at code time, `kill` default. The implementer re-checks with `anchor.py`/`rules.py` after `cargo fmt --all`.

| Row | Mutates | Killed by |
|---|---|---|
| M1 | `prepare`: `Some(step_blocks_for(..))` branch -> `None` (the bound never applies in device-paced) | S1 (step 1 received 16), S3, S5b, S5c |
| M2 | the receive loop's bound test -> never true (loop never stops at N) | S1, S3, S8 |
| M3 | `prepare`: `None` branch -> `Some(..)` (bound in Simulation) | S2 |
| M4 | the bound comparison `>=` -> `>` | S1 K = 17 (step 1 received 17), not K = N alone |
| M5a/M5b | constant `16` -> `1`, -> `64` | `1`: S1, S5a; `64`: S1 (received exactly 16), S3's first-pass `A.received == 16`, S5a (8192 -> 64) |
| M6 (new; no existing anchor: searches `link.receive`, `process_block(`, `block, carry)` in the lists found none) | the receive loop: remove `progressed = true;` inside it | S7a |
| M6b (new) | the receive loop: remove the `self.process_block(&block, carry)?` call | S1 (hash/bytes), S4 |
| M7 | the Action loop after the block loop (swap the two blocks) | S4a (log order), S8 |
| M8' (new; replaces the dropped stale-class row) | `step_blocks_for`: the scaling term `capacity.div_ceil(512)` -> `0` (a constant 16 for every capacity) | S5a (20 000 -> 40), S5b (20 000 rows `Err`), S5c orderly leg (killed by the RS-6 test: STEP_LIVELOCK) |
| M8'' (new) | `step_blocks_for`: `div_ceil(512)` -> `div_ceil(1024)` or `/ 512` truncating | S5a boundaries (8193 -> 17; 20 000 -> 40) |
| M9 (new) | `prepare`: read the capacity from a constant (`64`) instead of `request.feed.capacity` | S5b/S5c (capacity 20 000) |
| M10 | `take_drop_carry` use in a targeted Stop (the carry of queued blocks omitted) | S4b (trailing carry), S6 |

Dropped (rev 2: Sol minor): M8 (the `cleanup` reset; `prepare` assigns unconditionally); the planned row "route orderly cleanup through the live bounded step" collapses into M8'/M9, killed by the RS-6 test, because there is no separate cleanup path (the same capacity scaling serves both).

Equivalent mutants to expect and not chase: the order of `step_blocks` assignment among other `prepare` statements; the `until` argument.

Row hygiene (AGENTS §9 maintainability 4, 5): rows anchored on the old `while let Some((block, carry)) = link.receive()` text, if any, are retargeted (`impact_rows.py --base <start>` selects them).

## 7. Maintainability notes (reviewer checklist)

- One copy of the bound decision: `step_blocks_for` (the number) and `step` (the loop); none in `process_block`.
- State: `step_blocks: Option<usize>` is the single new field, written only in `prepare`; no `device_paced` bool next to it and no "budget remaining" across steps (a local count).
- Tests: `PumpedPair` serves S3 only now; `RecordingActions` is one seam used by S4a/S4b/S8; `unbounded_reference` one helper used by S1/S4b/S5b/S5c/S6; `GatedSink` lives only in `rs6_drain.rs`.
- Leftovers: none; Simulation tests are unchanged.

## 8. Open questions for the orchestrator

Settled (orchestrator, 2026-12-08, see s2-plan-dispositions.md): Q1 capacity-scaled bound, no hook/KL; Q2 older queued start accepted and pinned (S4b); Q3 deterministic model kept with first-pass oracle and seed, real coordinator Run for RS-6 (S5c); Q4 N = 16 private, latency claims removed. Remaining:
- **R1.** S5c needs a gate wrapper and a Provider double outside the kernel crate (the kernel's `tests/support` doubles are not shared). If the public `Assembly` API cannot assemble that Run, the fallback is the FakeDevice harness; I will report before choosing it, not drop the Run-level test silently.
- **R2.** For two Sinks the 513-round bound holds per Sink; an Executor feeding a Sink adds rounds (INFERRED a small constant). If a future Executor holds large backlogs of its own, its drain is its own decision (not this step).

## 9. What I did not verify

- No build or test was run. Whether `SteppedRef` construction needs the `testing` feature outside the Kernel (`module_api.rs:1220,1248` are `pub`); the exact Provider-stop vs data-thread-join order (`stepping.rs:379-404`, `ending.rs`), which decides the S5c gate; that a real Run can be assembled from `ezsdr-sink-capture/tests` with the public API (R1).
- The 1-3 µs per-pass overhead and the 160 µs-per-step figure (INFERRED from analysis.md).
- Existing `mutations.json` rows anchored on `step`'s present text; the implementer searches under `rules.py`. Sol's search found none for the receive loop; not re-run here.
