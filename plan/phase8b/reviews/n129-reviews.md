# #129 — reviews (Sol plan and code; Terra and Opus re-checks)

---- sol-plan.md

**Verdict: revise the plan before implementation.** Keep D1’s Bundle admission check and keep poll and T3 reads outside `device_gate`. D2 needs one rule for which cause wins, and D3 needs to check after the last lock that can delay native entry. The proposed tests cover both poll gaps, but they would leave the cause race, queued streamer calls, and F4 teardown unverified.

## Major

1. **A D3 refusal can erase the original UHD error.** RX on device 1 gets `UHD_ERROR_IO` → `check_with` sets the leaf’s `lost` bit → RX pauses while retrieving the error text or before Bundle stamps it → a control call on device 1 sees the bit and returns a generic lost error → Bundle caches that error and Core publishes it. The event and Manifest now name a refusal instead of the failing call. There is a second race even after Bundle has the genuine cause. An already-admitted call on device 0 can return a different loss and publish it first, or a panic, RX silence, or the 1 s rule can publish directly through `device_lost`. `OnceLock<Option<DeviceError>>` distinguishes an unset latch from an unknown cause, but its first writer does not establish which cause Core publishes. Test 3b covers a **later refusal** winning publication. Test 5c still publishes `first` first. Add the queued native refusal, reverse the publication order, and race a genuine second answer and a direct Core publisher. Assert the single event and timing row, including their exact cause. uhd.rs:272 (`crates/ezsdr-radio-uhd/src/uhd.rs:272`) · core.rs:1112 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1112`) · core.rs:2674 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2674`)

2. **D1–D3 leave native entry windows.** RX start or stop passes the new check holding `control` → waits for `stream.call` → an RX or TX FFI call sets leaf loss → the command acquires `stream.call` and still enters UHD. RX receive, TX send, and TX async have the same wait and no D3 check at all. Bundle’s check also admits a caller that can be descheduled before it enters the leaf. A compound method can issue another native request after loss, for example `ref_locked` after sensor enumeration, `apply` between setters and readback, or a timed tune’s command-time clear after a lost tune. Define admission at the last check after the relevant locks, and say explicitly which work an admitted operation can finish. Observe native entry with stub counters and a controlled lock handoff. A source scan cannot establish this behavior. uhd.rs:609 (`crates/ezsdr-radio-uhd/src/uhd.rs:609`) · uhd.rs:900 (`crates/ezsdr-radio-uhd/src/uhd.rs:900`) · uhd.rs:1038 (`crates/ezsdr-radio-uhd/src/uhd.rs:1038`) · uhd.rs:1129 (`crates/ezsdr-radio-uhd/src/uhd.rs:1129`)

3. **The proposed close exceptions can defeat F4 and same-args recovery.** Leaf A returns loss → Bundle sets the latch → its marking loop pauses before leaf B → Core is still clear → `close_device` or `cleanup` reaches B → B can free its streamer with its leaf flag still clear. Even after B is marked, forwarding `rx_close`, `tx_close`, or `close_streams` removes the native streamer owners. Their destructors skip the free, leaving no owners for `KEPT` to reclaim when the link comes back. Test 7c requires the forwarding that permits this and cannot see the native ownership. Preserve the owners of lost streamers. Test healthy close, loss before close, loss discovered outside Core before cleanup, unmarked dead `Drop` probing and keeping the handle, marked `Drop` skipping the probe, and same-args reopen freeing the kept streamers before the device once it answers and no peer is live. bundle.rs:268 (`crates/ezsdr-radio-uhd/src/bundle.rs:268`) · core.rs:1572 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1572`) · mod.rs:904 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:904`) · uhd.rs:359 (`crates/ezsdr-radio-uhd/src/uhd.rs:359`) · uhd.rs:652 (`crates/ezsdr-radio-uhd/src/uhd.rs:652`) · uhd.rs:1189 (`crates/ezsdr-radio-uhd/src/uhd.rs:1189`)

4. **C1 fixes the flag order but puts leaf callbacks under `streams`.** At present, poll passes its old check → Core stores `lost` → `release_streams` can emit refusals → poll reaches an unmarked Bundle. Move the admission mark ahead of the Core store, after booking the stream end. The plan moves the entire fan-out there, though `FakeDevice::mark_lost` takes its state mutex and `Device::mark_lost` is a trait callback. If that callback waits, Stop waits for `streams` before its first bounded join. Test 10 passes under exactly that lock scope and does not show that the Bundle refuses while publication is paused. Exercise the actual poll/read boundary while publication is paused, prove the end is booked before Core exposes loss, and check which locks marking holds. Also pin the existing indirect wait: a poll holds native `control`, an open/rate read/RX command holds `device_gate` waiting for `control`, and a second owner waits to publish loss. D3 alone does not remove that wait. core.rs:1082 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1082`) · core.rs:1112 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1112`) · core.rs:1169 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1169`) · device.rs:2567 (`crates/ezsdr-radio-uhd/src/device.rs:2567`) · mod.rs:856 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:856`)

5. **`describe` is a hardware path, and the Authority is a missing caller.** During binding, device 0’s pretty-print or channel read returns lost → `describe` absorbs it into JSON → Bundle continues to device 1 without a Bundle cause. A later D3 refusal can supply the wrong error text. The marked variant is also unsafe during fan-out: an unmarked follower can still take `control` and query UHD. `Value` explains the API shape, but it does not make the call safe. Define the marked description result and how the first description loss reaches the binding caller. Separately, `uhd-clock` or an Authority wait can find the first loss and only count a failed anchor read. Test that the Authority stops entering leaves after the mark and that the Provider’s eventual publication uses the recorded cause. bundle.rs:281 (`crates/ezsdr-radio-uhd/src/bundle.rs:281`) · uhd.rs:717 (`crates/ezsdr-radio-uhd/src/uhd.rs:717`) · mod.rs:351 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:351`) · authority.rs:99 (`crates/ezsdr-radio-uhd/src/authority.rs:99`) · authority.rs:462 (`crates/ezsdr-radio-uhd/src/authority.rs:462`)

6. **Test 7a fails on the proposed correct Bundle.** Mark a two-leaf Bundle → invoke `failing("serial")` → `only()` intentionally returns a non-lost mapping refusal before admission. The same applies to five other singular methods and unopened stream calls at N=2. `failing()` also includes `raise_thread_priority`, which the plan intentionally forwards at every N. Open valid RX and TX streams before marking, test singular calls at N=1 and indexed or routed calls at N=2, and assert the appropriate cause for each form of mark. Test 7b catches N129-3’s literal `self.leaves[i]` replacement, but `self.leaves.first().unwrap().time_now()` escapes the proposed scan. To kill the actual reread regression, mark the Bundle as the subdevice setter returns `Ok` and assert that the leaf’s **channel-read counter** stays unchanged. Those reads are absent from `RecSpy::log()`. bundle.rs:204 (`crates/ezsdr-radio-uhd/src/bundle.rs:204`) · bundle.rs:246 (`crates/ezsdr-radio-uhd/src/bundle.rs:246`) · bundle.rs:459 (`crates/ezsdr-radio-uhd/src/bundle.rs:459`) · bundle.rs:903 (`crates/ezsdr-radio-uhd/src/bundle.rs:903`)

7. **The FFI tests and their rows cannot run as specified.** Run N129-10 or N129-11 with the listed settings → `uhd.rs` is excluded by default → the filter selects zero tests. Add `features: ["uhd"]` to both rows and run the feature-enabled suite. With the feature on, changing `dummy()` to start unmarked still breaks the existing PPS and count tests: the first IO failure marks the dummy and the next method returns the guard refusal instead of exercising its classifier. Use fresh fixtures per loss case. For 8a, reset shared stubs under `TEST_LOCK`, add entry counters for stream open (`OPEN_STREAM_*` are input flags), and include `time_now` and `ref_locked`. A `#[cfg(test)]` null-handle branch in production `Drop` bypasses the `answers` decision and can put more null handles in `KEPT`. Use a test-owned handle and `answers`/free stubs to exercise the real Drop paths. Cargo.toml (`crates/ezsdr-radio-uhd/Cargo.toml`) · uhd.rs:1219 (`crates/ezsdr-radio-uhd/src/uhd.rs:1219`) · uhd.rs:1369 (`crates/ezsdr-radio-uhd/src/uhd.rs:1369`) · uhd.rs:2094 (`crates/ezsdr-radio-uhd/src/uhd.rs:2094`) · uhd.rs:2412 (`crates/ezsdr-radio-uhd/src/uhd.rs:2412`)

8. **Existing gate mutants are masked by the new guard.** In P511, publish loss at `rates_before_gate` → remove the Core recheck → Bundle refuses → the current test still gets `lost: true` and no leaf call. P1290 and the N117 rows that preserve the probe have the same masking risk. For example, N117-2 bypasses admission, but Bundle refuses the start and the test accepts either error because both begin `UR-15:`. Audit those rows and the N108 siblings even where their anchors are unchanged. Where the Core gate still owns a distinct behavior, observe its result or serialization directly. `N8B2A-45` also needs a second explicit mark or a second already-admitted loss in its selected test. A call newly refused by Bundle never exercises repeated fan-out. mutations.json:5950 (`plan/maintenance/tools/mutations.json:5950`) · mutations.json:28881 (`plan/maintenance/tools/mutations.json:28881`) · mutations.json:32353 (`plan/maintenance/tools/mutations.json:32353`) · core.rs:2314 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2314`) · mod.rs:1749 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1749`)

## Minor

- **Pin the remaining caller sequences at the right boundary.** Test 2’s N=1 first read is at 500 ms. Test 4 calls `t3_floor` directly with an unopened stream, so it cannot prove the real recovery refrains from sending or reading async reports. Use the existing opened-stream recovery fixture and park before the indexed floor read. The other uncovered owner sequences are RX receive after its last check, TX held tail → payload, EOB and async after their checks, and RX open → untimed stop. Existing prepare/arm tests cover pre-loss behavior and several genuine lost answers. They do not cover a mark between two operations. Include a positive live twin for each boundary selected. control.rs:2207 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2207`) · core/t3.rs:526 (`crates/ezsdr-radio-uhd/src/provider/core/t3.rs:526`) · rx.rs:273 (`crates/ezsdr-radio-uhd/src/provider/rx.rs:273`) · tx.rs:672 (`crates/ezsdr-radio-uhd/src/provider/tx.rs:672`) · tx.rs:884 (`crates/ezsdr-radio-uhd/src/provider/tx.rs:884`) · tx.rs:1368 (`crates/ezsdr-radio-uhd/src/provider/tx.rs:1368`) · core.rs:1531 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1531`)
- **Keep the single-thread poll fixtures.** They are deterministic and the existing per-device tests cover reset and independence. They use immediate replies, so moving the 1 s start to the end of the first failed read could pass them. Drive the manual clock inside a scripted non-lost read and check the threshold from entry. For the concurrency cases, use acknowledged checkpoints and count calls. Treat a watchdog expiry as infrastructure under note 51. The Fake can sleep on `Unreachable`, and the UHD stubs can be parked, so a behavioral D3 test is feasible. control.rs:714 (`crates/ezsdr-radio-uhd/src/provider/control.rs:714`) · control.rs:2091 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2091`) · device.rs:1515 (`crates/ezsdr-radio-uhd/src/device.rs:1515`) · note 51 (`plan/phase8/51-test-timing.md:324`)
- **Finish the fixture and row audit before coding.** The existing routing test does healthy TX work after its RX loss cases. Move those cases to a fresh Bundle or to the end. The lost-rates test also has a final post-publication count of two. For `rx_recv`, keep its `RxRecv::Failed` adapter and route admission and error stamping through the same helper as the other operations. That makes N129-2 a bypass of the common helper. N129-5 needs a compiling alternate behavior since `OnceLock::set` cannot overwrite an initialized value, and N129-6 needs an in-scope target index. The hardware audit should name B9 unplug and same-args reopen. They exercise outcomes affected by this change even though it adds no numeric bound. bundle.rs:1226 (`crates/ezsdr-radio-uhd/src/bundle.rs:1226`) · bundle.rs:378 (`crates/ezsdr-radio-uhd/src/bundle.rs:378`) · core.rs:2364 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2364`) · hardware.rs:205 (`crates/ezsdr-radio-uhd/tests/hardware.rs:205`)
- **Put the admission rule in UR-29 once.** Have UR-2 and UR-16 cite it. Reconcile UR-2’s indexed error stamping and close forwarding, UR-7’s periodic hardware re-read, UR-17’s receive-admission wording, and UR-29’s Stop/cleanup wording with the actual lock and exception semantics. If the cause precedence changes, reconcile UR-16’s panic message and KL-49’s attribution too. Name the actual tests in indented `*Test:*` lines. Keep the issue number and the rationale in the Changes record. design/18-uhd-radio.md:108 (`design/18-uhd-radio.md:108`) · design/18-uhd-radio.md:217 (`design/18-uhd-radio.md:217`) · design/18-uhd-radio.md:319 (`design/18-uhd-radio.md:319`) · design/18-uhd-radio.md:475 (`design/18-uhd-radio.md:475`) · KNOWN_LIMITATIONS.md:60 (`KNOWN_LIMITATIONS.md:60`)

## Note

Keep the fix inside the UHD Provider boundary. A nonblocking Bundle admission check addresses all shared callers. Keep the admitted-operation boundary explicit, preserve ownership for F4, and resolve cause precedence before adding D3’s synthetic refusal. Putting poll and T3 reads under `device_gate` would make a blocked read directly hold up loss publication. Checking only `check_device` would leave T3 and the Authority exposed.

Reviewed `work/n129` at `a56c720a` read-only. The test and mutation outcomes above are from source inspection.
---- recheck-plan-terra.md

**Verdict: revise v2 before implementation.** It closes most of Sol’s findings under the recorded dispositions, but its proposed latch is not nonblocking, and two test oracles need correction.

**Major findings**

1. **The proposed latch can block loss publication.** Thread A starts `OnceLock::set(Some(cause))` and is descheduled during initialization → thread B enters `device_lost_locked`, holds `streams`, and calls `set(None)` → B can block waiting for A, delaying Stop and loss publication. `OnceLock::set` is documented to *potentially block* during another initialization; v2 §0 calls it “one atomic operation, no lock.” This contradicts M4’s adopted nonblocking split. Use a design with a demonstrably nonblocking closure path and test contention, including the first-cause rule.

2. **Test 10b can turn a live mutant into an infrastructure error.** Remove Core’s latch closure → P parks at `device_lost_admission_closed` → Q’s reference and time reads succeed, so Q never publishes a refusal and never reaches `device_gate_waiting` → the watchdog expires instead of producing an assertion failure. Have Q report both completion and gate-wait outcomes; assert a completed leaf read as the wrong outcome. Test 10a can still kill N129-10; **10b cannot kill it as specified** under note 51.

3. **Test 4 does not observe the async-read claim.** Loss before the second floor read → an incorrect recovery issues `tx_async` → `t3_calls()` filters out `tx_async`, so the stated call-shape assertion passes. Count async entries separately. See test_support.rs (`crates/ezsdr-radio-uhd/src/provider/test_support.rs:408`).

**Sol findings against the dispositions**

| Finding | Status | Reason |
|---|---|---|
| M1 | **Closed** | D3 is dropped; §1 tests 3b and 5c cover a refused call publishing the retained cause first. Competing genuine causes are explicitly outside the promise. |
| M2 | **Closed** | §0 and §6 define admission at Bundle entry and allow admitted operations to finish, including queued native work. |
| M3 | **Closed** | §0 leaves close, drop and teardown unchanged, as disposed; existing tests remain the check. |
| M4 | **Not closed** | The proposed `OnceLock::set` can block while `streams` is held. Also, test 10a checks `lost_at`, not directly that `streams.end` completed before exposure. |
| M5 | **Closed, with execution detail open** | §1 test 11 covers Authority refusal and attribution; `describe` remains the decided exception. §8 leaves the deterministic re-read mechanism unresolved. |
| M6 | **Closed** | §1 tests 7a–b use valid streams, separate N=1/N=2 cases and observe the channel reread counter. |
| M7 | **Closed** | D3 and its FFI changes are dropped. |
| M8 | **Not yet closed** | §4 identifies the affected rows and proposes distinguishing assertions, but explicitly defers determining survivors and correcting their tests to phase B. |
| m1 | **Not fully closed** | The opened-stream T3 fixture is adopted, but test 4 cannot observe its claimed absence of async reads. Other owner boundaries are excluded by disposition. |
| m2 | **Partly closed** | Acknowledged checkpoints are planned, but 10b’s wrong-code path ends at an infrastructure watchdog; the slow-read threshold test is conditional on editing existing tests. |
| m3 | **Closed for planning** | §5 identifies fixture changes; §2 revises N129-5/-6 and `rx_recv`. Actual compilation and remaining fixture outcomes await implementation. |
| m4 | **Closed for planning** | §6 puts the admission rule in UR-29 and cites it from UR-2 and UR-16. |

**Additional test and mutation notes**

- The independent scenarios for poll gaps, cross-leaf loss, compound rereads and Authority reads are represented in v2. Admitted native operations and teardown are explicitly governed by the dispositions; I found no new counterexample requiring those decisions to be reopened.
- Test 11 needs an acknowledged re-anchor checkpoint or a direct deterministic read. Its current “force the next re-read” is unresolved, and an uncontrolled background re-anchor could change the counters between assertions.
- Test 10a should observe the end state itself, not only `lost_at`: core.rs (`crates/ezsdr-radio-uhd/src/provider/core.rs:1123`) assigns `lost_at` immediately **before** calling `streams.end`.
- Apart from the stated N129-10/10b mismatch, the proposed new rows have named tests that appear capable of killing them by inspection. The actual survivors among the existing rows remain unknown until the authorized remote mutation run; this review did not run them.

Reviewed read-only at `a56c720a`; no files, builds or mutation tools were changed or run.
---- recheck-plan-opus.md

# #129 test plan v2 — re-check (Opus, read only, 2026-12-04)

Base `work/n129` = a56c720a. Nothing built or run; all from source. Paths under `crates/ezsdr-radio-uhd/src/` unless stated.

## 0. My scenarios (written from the code before reading the plan files)

| # | Sequence | Wrong outcome to catch |
|---|---|---|
| S1 | poll: `is_lost()` false (control.rs:296) → another owner publishes → `ref_locked_of` / `time_now_of` | a leaf read on a dead link |
| S2 | the refusal comes back `lost: false` | poll books `time_read_failed` and starts UR-29's 1 s count; `t3_floor` retries to `T3_READ_CAP` and closes (core.rs:1320-1331) instead of ending on the loss |
| S3 | A's lost answer latches through `stamp` (bundle.rs:68) → B's refused call publishes first | DEVICE_LOST names B's device or "device unknown" |
| S4 | latch closed after `lost.store` (core.rs:1125) | a thread that passed its `is_lost` check reaches an unmarked Bundle |
| S5 | the latch shares or suppresses `marked`'s swap (bundle.rs:424) | a Core-only publication (1 s rule, silence, panic) never fans `mark_lost` out to the leaves → F4 broken |
| S6 | a `lost: false` error closes the latch | the 1 s rule never gets a second read |
| S7 | close/close_streams/describe/rx_packet_samples routed through the latch | F4/KEPT ownership changes; `close_streams` stops reaching leaves |
| S8 | uhd-clock's `read` (authority.rs:104) after the latch | the Authority reads a dead link |
| S9 | an instant refusal in a loop that today blocks in UHD | busy spin (checked: poll sleeps `POLL`, TX owner idles on `is_lost` tx.rs:245, Authority naps, `t3_floor` returns on a lost error: none spins) |
| S10 | a reopen gets a latched Bundle | permanent refusal (checked: one `Bundle` per open, ezsdr-server/src/catalogue.rs:207: not reachable) |

## 1. Sol's findings under the dispositions

| Finding | v2 | Reason |
|---|---|---|
| M1 | closed | D3 dropped (§0, no `uhd.rs` change). D2 narrowed to "a refused call returns the first answer the Bundle saw" (§0). Reverse order: 3b (refused poll publishes first, A's cause) and 5c. No promise about concurrent genuine causes, as the disposition says. |
| M2 | closed | §0's last bullet and §6 UR-29 state the entry-only admission. No test claims more. |
| M3 | closed | §0 first bullet, §3 table: close, drop, `describe` and teardown are not routed. §5 keeps the F4/KEPT tests unchanged. See minor 2 for the missing pin. |
| M4 | closed | Latch split: `close_admission` is one `OnceLock::set` after `streams.end` and before `lost.store`. The fan-out stays where it is now. 10a pins the booked end, `!is_lost`, the refusal, and no `mark_lost` under `streams`. 10b covers the real poll boundary. The indirect wait through `control` is existing behaviour that UR-29 already describes ("While uhd-control waits inside a UHD call…"). |
| M5 | closed | `describe` is a listed exception (§3). The Authority gets test 11. See minor 3 for its oracle. |
| M6 | closed | 7a has valid streams opened first, singular methods at N=1, indexed and routed methods at N=2, and the mapping refusals asserted apart. `raise_thread_priority` is out of the refused set (N129-11). 7b uses `channel_reads()`, not a scan. |
| M7 | closed (moot) | No `uhd.rs` edit and no `features` row. |
| M8 | closed as a process | The §4 table names the rows, gives the expected masking and adds a distinct observation for each. N8B2A-45 is retargeted to an explicit second `mark_lost()`. The verdicts wait for the phase B run, which the plan says (§8). Any masked row the table misses shows up anyway as a survivor in step 6's full run. |
| m1 | closed | Both poll seams (1, 2). T3 runs on `held_rig` + `DropAckOfSend(0)` (4). Each has a live twin. The other owner sequences are out of scope, as M2 decides. |
| m2 | closed | The UR-27/29 tests stay untouched. Their rule is given if one is edited (6). |
| m3 | closed | §5 covers the routing test order, the lost-rates final count of 1, and `rx_recv` through the shared `admit`/`stamp_error` (N129-2 bypasses it). N129-5 (`Some(..)`→`None`) and N129-6 (`Some(0)`) compile. |
| m4 | closed | §6 puts the rule once in UR-29, and UR-2 and UR-16 cite it. KL-49 is unchanged with its reason. See the note on the bundle.rs:7 doc line. |

## 2. My scenarios that v2 misses

- S7 is half covered (minor 2). `close_streams` after `mark_lost` is pinned by `bundle_m2_aggregates` (e) (bundle.rs:1103-1110). Nothing checks that `rx_close`, `tx_close`, `describe` and `rx_packet_samples` still reach the leaf after the latch. `bundle_of_one_forwards_every_trait_method_to_handle_0` calls them before its `mark_lost` (bundle.rs:878-894).
- S1–S6 and S8 are covered (1, 2, 3a/b, 4, 5a-c, 6, 10a, 11). S5 is covered by 10a's last record: one `mark_lost` after a Core-only `device_lost`. S9 and S10 need no test.

## 3. Tests that pass on wrong code, fail on correct code, or depend on scheduling or the wall clock

**Minor 1 — 10b ends in its watchdog on wrong code, and its fallback is wall-clock-ordered.**
- On N129-8 or N129-10, Q's `ref_locked_of` and `time_now_of` both reach the leaf and Q returns. `device_gate_waiting` never fires, so the test waits for "Q refused and waiting" until the `bounded` watchdog expires. Note 51 stage M scores that as `ERROR`, not `killed`. The rows still die by assertion in 10a, so no row is lost, but 10b's verdict on wrong code is a bound.
- The §8 fallback ("park the publisher in a probe with a bounded wait") is worse. If P resumes early, it closes the latch before the test thread reads, so N129-8 passes by timing.
- Fix: run Q on the test thread and have the `device_gate_waiting` probe, which fires on Q's thread before Q blocks, release P. Then `Control` need not be `Send`, nothing is timed, and on wrong code Q returns without the probe, so the leaf-log assertion fails by itself. Release P after that assertion.

**Minor 2 — the D1 exceptions are not pinned after the latch** (see §2).
- The brief asks for one row for "each exception that would be wrong if dropped". v2 has a row only for `raise_thread_priority` (N129-11).
- A phase B slip that routes `rx_close`/`tx_close` through `admit` breaks UR-29's F4 statement (the leaf decides to keep its streamers), and no test or row would notice.
- Fix: add a block to 7a. After the latch, `rx_close 5`, `tx_close 3`, `describe` and `rx_packet_samples 5` each reach the leaf, exactly as today. This asserts no more than today's forwarding, so it fits M3's disposition. Add one row: `rx_close` behind `admit`.

**Minor 3 — test 11's counts depend on uhd-clock's scheduling, and its last assertion has no Core.**
- uhd-clock re-reads on its own thread (authority.rs:462-491). `next_wakeup` and `wait_until` also call `reanchor`. "`failed_reads()` rises by one per attempt" and "`refusals()` rises likewise" are exact counts sampled while that thread can add a read between the two loads.
- Fix: force one read through the `hooks::take` pause (authority.rs:458, 483) and assert at that held point. Otherwise assert "≥ 1 and no `time_now` in the leaf log"; that log assertion holds under any schedule.
- "`publish_loss(&bundle.time_now().unwrap_err())` event text" needs a `Core`, which an Authority test has no rig for. 3b already pins that a kept cause is what gets published. Drop it from 11.

**Minor 4 — `refusals()` as the oracle for masked rows (§4).**
- It counts across the whole Bundle. It is a valid oracle only where the test's own threads are the only device callers. That holds in the rigs I read: P511 at core.rs:2314 (`rig_on`, one reader thread) and P1290 at rx.rs:5463 (owner driven by hand).
- For any rig with running owner or control threads, assert the call site's own result or text instead. Text works because the Core gate's message differs from the Bundle's.
- `refusals()` is `cfg(test)` in the lib. A masked row whose killer is in `tests/fake.rs` or `ezsdr-acceptance` cannot use it.

**Note — test 4.** `refusals() == 1` and the shape `["open","send","close","open"]` assume the recovery makes no Bundle call after a lost floor read (no `tx_async` drain). I could not tell this without running it. If a drain exists, it is refused and counted, and the test fails on correct code. Phase B should confirm it on the first run.

**Note — 7b's hook.** It must close the Bundle with `mark_lost()` while `set_subdev_spec` answers `Ok`. A lost answer would stop at the first `?` and never reach the re-read. The fan-out then calls `RecSpy::mark_lost` on the same spy, so the hook has to run outside `RecSpy`'s log lock. It must also hold the Bundle weakly or by a separate `Arc`, to avoid a cycle.

## 4. Mutation rows no planned test kills

None among N129-1…11 and the retargeted N8B2A-45. Each named killer observes the mutant by assertion:
- N129-1: 7a
- N129-2: 7a's `rx_recv` case
- N129-3: 7b
- N129-4 and N129-5: 5a
- N129-6: 5b
- N129-7: 6
- N129-8, -9 and -10: 10a. Inside the probe, `time_now_of` reaches the leaf (refusals 0), or the leaf log shows `mark_lost` too early.
- N129-11: forwards test, bundle.rs:894-898

Caveats:
- N129-7 "at the latch only" needs `stamp_error` written with the latch outside the fan-out's `if`. If phase B keeps one `if e.lost { … }`, the mutant is the whole `if true`, which 6 still kills (no `mark_lost`). Either form works.
- Not a row, but unpinned: removing `close_admission(None)` from `Device::mark_lost` is killed only by 5b and 7a's bare-close case. Both production callers (core.rs:1128 and `stamp_error`) close the latch first, so in production that line is redundant. Keep it for the "bare `mark_lost`" semantics UR-29 will state, or drop it together with that clause. A row is optional.

## 5. Notes

- bundle.rs:7 ("the `Bundle`'s own refusals carry none") becomes false: a latched refusal carries the first answer's device. Add it to phase B's text edits. design/18 UR-2's "`device` the index in `args` of the device whose call failed" stays true if read as the original call.
- After the latch at N=2, the mapping refusals (`only`, `stream_leaf`) still come first and are not losses (7a asserts this). That is today's behaviour, unchanged.

## Verdict

No major findings. v2 closes M1–M8 and m1–m4 under the dispositions. Before phase B codes: apply minors 1–3 (the 10b handshake, the exception pins plus one row, and test 11's oracle), and adopt minor 4's rule for the §4 audit.

---- sol-code.md

**Hold #129 for the arm diagnostic and the scheduling-dependent tests.** The Bundle latch closes the reported poll, T3, and Authority gaps at leaf admission. I reviewed `a56c720a..410b1d92` on `work/n129` read-only, wrote the failure scenarios before opening the cached plan, and compared the code with the final dispositions.

## Major

1. **Arm can blame the healthy USRP.** `ref_locked_of(i)` can now return a loss originally reported by a different device. `refuse` uses `error.device` for `DEVICE_LOST` and the timing row, but arm formats its rejection with the loop index `i`. Use the stamped device for the rejection too. provider/mod.rs:63 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:63`), provider/mod.rs:708 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:708`), bundle.rs:92 (`crates/ezsdr-radio-uhd/src/bundle.rs:92`)

   ```text
   prepare succeeds with d0 internal and d1 external
   uhd-clock: time_now(d0) → lost("link down"); Bundle closes
   arm: ref_locked_of(d1) → stored loss from d0; no d1 leaf read
   observed: rejection "UR-13: device 1: link down"
             DEVICE_LOST and timing.device_lost identify device 0
   ```

2. **The new P476 test can reject correct code.** `rx_start_admitted` releases `device_gate` before `start` calls `publish_loss`. The already-running RX owner can win the gate and publish the same cause. The test requires `start` to win. Keep the integration test for the event and teardown, and arrange the mutation test so the owner cannot publish before `start` reaches its own publication point. provider/core.rs:1590 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1590`), provider/mod.rs:803 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:803`), provider/mod.rs:1777 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1777`)

   ```text
   start: rx_start(1) → lost; Bundle closes; release device_gate; pause
   uhd-rx-s0: next recv is refused with that cause; publish DEVICE_LOST
   start: resume, call publish_loss, stop owners, return Rejected
   observed: one correct event, but P476's baseline fails on the publisher ID
   ```

3. **The Authority test can fail on a correctly counted re-anchor.** The two baseline counters are sampled independently while `uhd-clock` is running. This misses the disposition to drive a re-anchor with the existing pause hook. Use that hook and assert the failed-read advance and absence of leaf I/O. authority.rs:101 (`crates/ezsdr-radio-uhd/src/authority.rs:101`), authority.rs:608 (`crates/ezsdr-radio-uhd/src/authority.rs:608`), authority.rs:943 (`crates/ezsdr-radio-uhd/src/authority.rs:943`)

   ```text
   test: read failed_before = F
   uhd-clock: one refusal increments both counters
   test: read refused_before = R + 1
   uhd-clock: k more refusals increment both counters
   observed: failed delta = k + 1, refused delta = k; correct code fails
   ```

## Minor

- **N117-2 uses a Bundle-wide counter for a stream-specific assertion.** Stream 0 can pass its final loss check, pause, and have its receive refused after closure. The correct gate still stops stream 1, but `refusals() == 0` fails. Assert stream 1’s exact `UR-15` pre-start refusal as planned. provider/rx.rs:273 (`crates/ezsdr-radio-uhd/src/provider/rx.rs:273`), provider/mod.rs:813 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:813`), provider/mod.rs:1773 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1773`)
- **The publication test observes `lost_at`, not the booked end.** Moving `streams.end` between the latch probe and the `lost` store leaves every assertion green. Observe the actual end at the probe. Revisit J58 with that test in view. Its re-anchored mutant moves both closure and the Core flag ahead of the end, and its equivalence justification says a test cannot observe the order. The current probe can already observe the flag order. provider/core.rs:1122 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1122`), provider/core.rs:2745 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2745`), mutations.json:728 (`plan/maintenance/tools/mutations.json:728`)
- **Two planned observations are still missing.** The T3 test never counts `tx_async` separately. `t3_calls` only sees open, send and close, so an extra empty report read before attempt two’s floor can go unnoticed. The n99 loss case now refuses the send before it enters the leaf, so it lost coverage of a short return from an admitted send after publication. Keep the pre-admission assertion and exercise the admitted send at a leaf-side checkpoint. core/t3.rs:553 (`crates/ezsdr-radio-uhd/src/provider/core/t3.rs:553`), provider/test_support.rs:408 (`crates/ezsdr-radio-uhd/src/provider/test_support.rs:408`), tx/tests/n99.rs:210 (`crates/ezsdr-radio-uhd/src/provider/tx/tests/n99.rs:210`)
- **A fixture timeout can masquerade as a mutation kill.** The paused publisher’s `recv_timeout().expect(...)` emits no infrastructure marker, and the OnceLock test writes its marker through libtest-captured `eprintln!`. Use the existing direct-to-stderr helper for these bounds. provider/control.rs:2517 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2517`), bundle.rs:1886 (`crates/ezsdr-radio-uhd/src/bundle.rs:1886`), provider/test_support.rs:523 (`crates/ezsdr-radio-uhd/src/provider/test_support.rs:523`)
- **Two re-anchored rows also remove admission.** N8B2A-37 should substitute zero for a failed count read, and N8B3A-3 should bypass error stamping. Both replacements invoke the leaf directly, so they also bypass the new latch. Preserve admission in each replacement. mutations.json:32270 (`plan/maintenance/tools/mutations.json:32270`), mutations.json:34975 (`plan/maintenance/tools/mutations.json:34975`)
- **Tighten the new spec wording and lifecycle API.** UR-2 says indexed calls stamp the error they return with the requested index, which is false for a refusal carrying another leaf’s cause. UR-29 should say the first loss *recorded* by the Bundle, which a refusal can already see while the original caller is still marking the leaves. Keep the admission rule in UR-29 and cross-reference it from UR-2 and UR-16, per DA-1. In code, `stamp_error` closes admission twice through `mark_lost`, and the public bare-close method exposes a state transition only Core needs. design/18-uhd-radio.md:112 (`design/18-uhd-radio.md:112`), design/18-uhd-radio.md:479 (`design/18-uhd-radio.md:479`), bundle.rs:75 (`crates/ezsdr-radio-uhd/src/bundle.rs:75`), bundle.rs:469 (`crates/ezsdr-radio-uhd/src/bundle.rs:469`)

## Notes

- A single-device Run with a declared TX owner and no open TX streamer can now end earlier. After `uhd-clock` records a loss, the idle owner can publish it at its next report check. Previously the leaf returned `Ok(None)` for that check and uhd-control could publish on a later poll. Removing the TX owner isolates U43’s intended path. The KL-2 bench timings describe the RX-silence and non-lost time-read timeout paths, which the latch leaves in place. KL-49’s wait still applies to calls admitted before closure. I found no basis from source review to revise those measured values. provider/tx.rs:261 (`crates/ezsdr-radio-uhd/src/provider/tx.rs:261`), uhd.rs:1148 (`crates/ezsdr-radio-uhd/src/uhd.rs:1148`), tests/fake.rs:4245 (`crates/ezsdr-radio-uhd/tests/fake.rs:4245`), KNOWN_LIMITATIONS.md:24 (`KNOWN_LIMITATIONS.md:24`), KNOWN_LIMITATIONS.md:60 (`KNOWN_LIMITATIONS.md:60`)
- I found no new lock cycle, duplicate publication, or escalation of a non-lost UHD error. The Release/Acquire latch and nonblocking cause read support the decided ordering. Calls already admitted can still enter native I/O after waiting on a leaf mutex, as the final disposition allows. Close, description, and F4/KEPT retain their existing paths. bundle.rs:75 (`crates/ezsdr-radio-uhd/src/bundle.rs:75`), provider/core.rs:1105 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1105`), uhd.rs:663 (`crates/ezsdr-radio-uhd/src/uhd.rs:663`), uhd.rs:877 (`crates/ezsdr-radio-uhd/src/uhd.rs:877`)

`git diff --check` and `rules.py --base a56c720a` passed. The cached full mutation run reports all 19 N129 rows killed and predates the P476 and U43 fixture changes. I did not rerun tests, mutations, or the bench.
---- recheck-code-terra.md

**Re-check: hold for two issues.** The Authority test can report an infrastructure timeout as a mutation kill, and UR-29 promises admission closes earlier than the implementation guarantees.

**Major**

1. **UR-29’s new wording overstates the admission boundary.** bundle.rs:79 (`crates/ezsdr-radio-uhd/src/bundle.rs:79`), bundle.rs:92 (`crates/ezsdr-radio-uhd/src/bundle.rs:92`), design/18-uhd-radio.md:479 (`design/18-uhd-radio.md:479`).  
   Sequence: a leaf returns loss → `stamp_error` records the cause → that thread pauses before `mark_lost` closes admission → another call passes `admit` and reaches a leaf. The spec says no new call reaches a leaf **from recording** the answer, so this observable outcome violates the text. The requested latch behavior is instead achieved once admission closes. Wording the boundary around closure after recording would match the implementation.

2. **The Authority mutation can be counted as killed by an unmarked timeout.** authority.rs:675 (`crates/ezsdr-radio-uhd/src/authority.rs:675`), authority.rs:954 (`crates/ezsdr-radio-uhd/src/authority.rs:954`), mutations.json:38631 (`plan/maintenance/tools/mutations.json:38631`).  
   Sequence: N129-18 removes admission → the closed Bundle’s re-anchor reaches the healthy spy and succeeds → `failed_reads()` stays zero → `until` expires and panics without `EZSDR-INFRA:`. The mutation runner can count that wall-clock bound as a kill, rather than an error or a direct assertion of the wrong leaf read. Signal completion of the re-anchor independently of its result, then assert the counters and log.

**Minor**

- **N8B2A-43 changes more than its stated intent.** mutations.json:32331 (`plan/maintenance/tools/mutations.json:32331`), bundle.rs:469 (`crates/ezsdr-radio-uhd/src/bundle.rs:469`). Removing `mark_lost()` removes both leaf marking *and* admission closure, because closure now lives inside `mark_lost`. Preserve `close_admission()` in the mutant so it tests the stated missing leaf marks.

**Original findings**

| Finding | Status | Evidence |
|---|---|---|
| M1 | **Closed** | Arm uses the error’s device, with a fallback; the two-device test checks rejection, event and row. provider/mod.rs:714 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:714`), provider/mod.rs:2937 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2937`) |
| M2 | **Closed** | The probe records calls to `publish_loss` by thread, so either publisher may win; P476 removes start’s call and cannot satisfy the caller assertion. provider/core.rs:1138 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1138`), provider/mod.rs:1776 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1776`), mutations.json:5805 (`plan/maintenance/tools/mutations.json:5805`) |
| M3 | **Not closed** | The original counter-sampling race is addressed with a paused re-anchor and held clock, but the N129-18 failure path has the unmarked bound above. authority.rs:932 (`crates/ezsdr-radio-uhd/src/authority.rs:932`) |
| m1 | **Closed** | The test asserts stream 1’s exact pre-start refusal instead of a Bundle-wide counter. provider/mod.rs:1764 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1764`) |
| m2 | **Closed** | The probe checks both `lost_at` and `ended`; J58 moves the end past that observation. provider/core.rs:2746 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2746`), mutations.json:728 (`plan/maintenance/tools/mutations.json:728`) |
| m3 | **Closed** | T3 counts `tx_async`; the new leaf-side hook exercises loss during an admitted short send, while the earlier test retains the pre-admission case. core/t3.rs:553 (`crates/ezsdr-radio-uhd/src/provider/core/t3.rs:553`), n99.rs:239 (`crates/ezsdr-radio-uhd/src/provider/tx/tests/n99.rs:239`) |
| m4 | **Closed for the identified bounds** | Both specified fixture bounds now write the marker directly; the new Authority bound above remains a separate problem. control.rs:2517 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2517`), bundle.rs:1886 (`crates/ezsdr-radio-uhd/src/bundle.rs:1886`) |
| m5 | **Closed** | Both replacements preserve admission while changing their named behavior. mutations.json:32268 (`plan/maintenance/tools/mutations.json:32268`), mutations.json:34973 (`plan/maintenance/tools/mutations.json:34973`) |
| m6 | **Not fully closed** | The indexed-refusal wording, duplicate close and API visibility are fixed; UR-29’s recording boundary remains incorrect as described above. design/18-uhd-radio.md:112 (`design/18-uhd-radio.md:112`), bundle.rs:75 (`crates/ezsdr-radio-uhd/src/bundle.rs:75`) |

The other re-anchored rows inspected—N101-02, N8B4G-7 and N67F-29—retain their stated intent. The new send hook is test-only; I found no production behavior change from it or the publication probe. This was a read-only source review; I did not run builds, tests or mutation tools.
---- recheck-code-opus.md

# #129 fix round — Opus re-check (read-only), 2026-12-04

Scope: `git diff 410b1d92..HEAD` (5d535fc3) with the code next to it. Nothing built, run or mutated; every "passes/kills" below is read from the code, not executed.

## My scenarios (written before reading sol-code.md / code-dispositions.md)

- S1 arm, cause from another device: d0 lost via uhd-clock's `time_now_of(0)` → Bundle closed with cause d0; `arm` reads `ref_locked_of(1)` → refused with d0's cause; wrong outcome: rejection "device 1: …" while event/row say device 0.
- S2 arm, generic cause: Bundle closed by the Provider's publication (cause `device: None`); `arm` reads device i → rejection falls back to "device i: UR-29: the device was lost before the call"; the publish is a no-op (already lost). Wrong outcome? Only if the reader takes "device i" as the lost device.
- S3 P476 test: start's `publish_loss` vs the running rx owner's publication; wrong outcome: the test requires one thread to win → fails on correct code.
- S4 Authority test: counters sampled while uhd-clock runs; or a mutant that admits the read leaves `failed_reads` at 0 forever → the test's wait, not its assertion, fails it.
- S5 T3: an extra `tx_async` after the publication (empty report read) unseen because only open/send/close are logged.
- S6 n99 u7b: hook runs `device_lost` on the owner's thread inside `tx_send`; wrong outcome: self-deadlock on `device_gate`/a line lock, or a test that passes with the abandon guard removed (N99-17).
- S7 rows: a re-anchored mutant that now also removes admission (stamp point closes only through `mark_lost`); the one remaining close line without a row.
- S8 spec: UR-13a still says the rejection names "device <i>" of the loop; UR-2 "stamp the error with i".

## 1. Sol's findings

| # | Status | Evidence |
|---|---|---|
| M1 | **closed** | `provider/mod.rs:714` names `e.device.unwrap_or(i)`; test `mod.rs:2937` (`ur_13_arm_names_the_device_…`) asserts rejection text, `lost_device == Some(Some(0))`, one event and one row naming device 0, and no `ref_locked` on device 1; row N129-20 reverts to `i`. Deterministic (no threads involved). |
| M2 | **closed** (differently from the disposition's wording, same intent) | `core.rs:1140` probe at `publish_loss` entry; `mod.rs:1781–1788` counts calls *on the test thread* == 1. Correct code calls it exactly once on that thread (`mod.rs:808`; `refuse` is only in prepare/arm); the owner's publication runs on its own thread and is not counted, so no race. P476 removes the call → count 0 → assertion kill. `is_lost()` holds after return because `device_lost` waits on `device_gate`. |
| M3 | **closed** | `authority.rs:933–971`: pause hook + held clock → exactly one re-anchor; `reanchor` makes one `time_now` (`authority.rs:100–117`), so `(1,0,0)` / `(1,1)` are fixed values, not timing. See finding m-A for the bound. |
| m1 | **closed** | `mod.rs:1765` exact `"UR-15: the device was lost before stream 1 was started"`; under N117-2 the latched Bundle refuses with the generic cause → "UR-15: UR-29: …" → kill by assertion. |
| m2 | **closed** | `core.rs:2746–2764` asserts (`:2752`) `lost_at && ended` at the latch probe; J58 (`mutations.json:728`) loses its equivalence note and is now killable by assertion. Note: the order it pins is observable only through the probe (every real observer takes `streams`), but UR-29 states it, so pinning is right. |
| m3 | **closed** | T3: `core/t3.rs:553–581` uses `LockSpy`, snapshots `tx_async` at publication and asserts no growth, one `tx_send`, refusals == 1. n99: `n99.rs:240` u7b publishes from `FakeDevice::on_next_send` inside the admitted send; u7 keeps the pre-admission case. See m-B for its power. |
| m4 | **closed** for the two named sites (`control.rs:2517`, `bundle.rs:1886/1901` write straight to stderr). A new instance came in with M3's fix: m-A. |
| m5 | **closed** | N8B2A-37 `self.call(i, …).unwrap_or(0)`, N8B3A-3 `{ self.admit()?; self.leaves[i]… }` keep admission. |
| m6 | **closed** | UR-2 `design/18-uhd-radio.md:112` (refused call carries the recorded cause), UR-29 `:479` "records"; `stamp_error` closes once via `mark_lost` (`bundle.rs:80–84`, `469–476`); `close_admission` is `pub(crate)` (`bundle.rs:90`). UR-13a left behind: m-C. |

## 2. What the fix misses or broke next to it

No major.

**m-A (minor) — N129-18's kill now goes through a 3 s bound with no infra marker.** `authority.rs:954` waits `until(failed_reads() > 0)` in the closed case; `until`/`bounded` (`authority.rs:661–681`) panic without `EZSDR-INFRA:`. Under N129-18 (admit removed) the re-anchor reaches the leaf, `time_now` succeeds, `failed_reads` stays 0 → the 3 s `until` panics → counted `killed`, and the real assertion (`!log.contains("time_now")`, `:967`) is never reached. On correct code a load-stalled run fails the same way as an assertion. Sequence: mutant N129-18 → `one_reanchor(true)` → release → leaf `time_now` Ok → `until` times out → "killed". This is the class m4 fixed elsewhere (plan/phase8/51-test-timing.md). Fix: wait on `failed_reads() > 0 || log has "time_now"` in both cases, so the mutant reaches the log assertion; optionally make `until` emit the marker.

**m-B (minor) — u7b's power is unshown.** No row names u7b alone. N99-17 (`finite_end.filter(|_| !self.core.is_lost())` → `finite_end`, filter `n99_u7`) matches both u7 and u7b, and its last kill (mutate-all.log:613) predates u7b and the fix round — so either u7's loss case still kills it (then u7b adds nothing proven), or only u7b does. Whether u7b fails with the guard removed is not recorded anywhere. Fix: run N99-17 with filter `n99_u7b` once (or narrow the filter to u7b) and record the killer. Also unverified by me (not run): the hook calls `device_lost` on the tx owner's thread inside `tx_send` (`device.rs:2370–2375`); a line lock or `device_gate` held by the owner across `tx_send` would trip `assert_line_free`/deadlock — the gate run settles it.

**m-C (minor) — UR-13a's text now contradicts the code it governs.** `design/18-uhd-radio.md:304`: "for each device … `i` … a failing `ref_locked` read refuses `UR-13:` too, with `device <i>: ` before its reason" — `<i>` is the device being checked. After M1 the rejection names the device the error carries (device 0 while checking device 1). The fix round added only a *Test* pointer (`:488`). Add one clause to UR-13a: "`<i>` being the device the error names (`DeviceError::device`, UR-29), else the one read".

**m-D (minor) — N8B2A-43's mutant now also removes the admission latch.** Old `cause.set; mark_lost()` → new `cause.set` (`mutations.json:32333`). Since the fix round the stamp point closes admission only inside `Bundle::mark_lost`, so this mutant leaves the Bundle open after a lost answer as well as unmarked — more than its name. Smallest fix: `new` = `let _ = self.cause.set(error.clone()); self.close_admission();`.

**m-E (minor) — the one remaining close on a lost answer has no row.** `bundle.rs:470` (`self.close_admission();` in `Bundle::mark_lost`) is now the only line that closes admission for both a lost answer and a bare `mark_lost`; before the fix round the stamp point closed too, so deleting either was equivalent. No row deletes it (search: every row whose `old` contains `close_admission`, `admit` or `closed` in bundle.rs — only N129-1/2/14–19, all on `admit`). Add a row deleting it, filtered to `bundle_a_refused_call_returns_the_first_lost_answer` (and/or `bundle_closed_by_a_bare_mark_lost`).

**note — S2, the generic-cause fallback.** `e.device.unwrap_or(i)` names the device read when the cause is generic (Bundle closed by the Provider's own publication). Then the loss is already published, `publish_loss` is a no-op, and the rejection reads "UR-13: device i: UR-29: the device was lost before the call" — the call to device i was refused, which is true; no other test or text says otherwise. Acceptable; m-C's clause covers it.

**note — production hooks.** `Core::probe` in `publish_loss` (`core.rs:1140`) is a no-op outside `cfg(test)` (`core.rs:960–970`); `FakeDevice::on_next_send` is `cfg(test)` field and call, taken out of its mutex before it runs (`device.rs:2370–2375`). Neither changes behaviour when unset. N67F-29's re-anchor (`if error.lost && false { probe; device_lost }`) keeps its intent.

**note — the fix round's rows and tests have not been through a mutation run.** mutate-all.log (11:01) predates 5d535fc3. Touched rows for the fix round's run (§7): J58, N8B2A-37, N8B2A-43, N8B3A-3, N101-02, N8B4G-7, N67F-29, N117-2, P476, N99-17, N129-17, N129-18, N129-20 (plus m-D/m-E's if adopted). J58 should now be killed by assertion; if it survives, `ended` is not set by `streams.end` before the latch.

Not checked: whether the new tests pass (not run); `rules.py`; KL entries (Sol's idle-TX-owner note, accepted by the orchestrator).

---- recheck2-terra.md

**Re-check: one item remains unverified.** I found no new major or minor defect in the second-round diff by source inspection.

- **T-M1 — closed against the revised contract.** UR-29 (`design/18-uhd-radio.md:479`) now places the boundary at the close, rather than cause recording as the disposition proposed. stamp_error (`crates/ezsdr-radio-uhd/src/bundle.rs:75`) records the cause, closes, then marks; trait `mark_lost` also closes before marking. The synchronous callback test (`crates/ezsdr-radio-uhd/src/bundle.rs:1864`) observes the cause and refusal while marking. The spy invokes the hook outside its locks.
- **T-M2 / m-A — closed.** The Authority wait (`crates/ezsdr-radio-uhd/src/authority.rs:954`) ends on either a failed read or a leaf read; its bound writes `EZSDR-INFRA:`. The removed-admission mutant reaches the leaf-read assertion rather than depending on the timeout.
- **m-B — not closed: evidence pending.** N129-22 (`plan/maintenance/tools/mutations.json:38671`) isolates u7b with the intended mutation, but I found no recorded result showing that u7b kills it. The disposition calls for a run and record; adding the row alone does not establish the result.
- **m-C — closed.** UR-13a (`design/18-uhd-radio.md:304`) matches the error-device selection and fallback in arm (`crates/ezsdr-radio-uhd/src/provider/mod.rs:714`).
- **m-D — closed.** N8B2A-43 (`plan/maintenance/tools/mutations.json:32331`) preserves admission closure and removes only leaf marking.
- **m-E — closed for the disposition’s stamping path.** N129-21 (`plan/maintenance/tools/mutations.json:38661`) removes that path’s close; the callback test should fail directly when its read reaches the leaf.

**Note:** The split leaves a separate close in trait `mark_lost` (`crates/ezsdr-radio-uhd/src/bundle.rs:478`). The bare-mark test (`crates/ezsdr-radio-uhd/src/bundle.rs:1847`) exercises it, but N129-21 does not mutate that separate close.

This was a read-only review. I did not run tests, builds, or mutation tools; mutation outcomes above are source-based except where explicitly noted as pending.