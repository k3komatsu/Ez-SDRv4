# 8b-4 — dispositions of every finding (decided by the orchestrator unless marked owner) and the owner's KL decisions, verbatim except local paths

---- 4a-dispositions.md

# 8b-4a — dispositions of the sub-step reviews (Opus high: opus-4a.md; GPT-6.1 Terra high: terra-4a.md), decided by the orchestrator

Full lists at 4a: 4000/4001 (G09 known). Local commit fc888114 on work/8b4.

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| T1 | Terra | major | RM-39 is charged to one key; `coerce` drops that key and keeps the other members in `applied` (c0/c1/c2 on timekeepers 0/1/1 in one stream → c0 and c2 still applied) | **rejected (note)**: this is the existing contract of every whole-configuration violation in `coerce` (RM-31, RM-32 use the same `attributed`/`remove` path, `channels.rs:546-556`): the violation is charged to one key, and a report with any rejection is refused whole (`admission.rs:216`). Terra agrees no path admits the stream. Changing how `applied` is reported for every whole-configuration rule is outside 8b-4 |
| T2, O-m5 | both | minor | RM-28 sentence and `identify`'s doc comment describe callers that 4b/4e add | **rejected**: 8b-4 lands as one squashed commit; 4b and 4e make them true. Carried as a check item into the 4b and 4e sub-step reviews and Sol's code review |
| T3, O-m3 | both | minor | rule text carries reasons (RM-39, UR-5b, UR-7f) and UR-5d joins several topics | **adopted**: reasons move to the *Changes* rows / the decision record; UR-5d split one topic per rule (new ids; no renumbering of existing ones) |
| T4 | Terra | minor | UR-5a says every refusal names the key and the element; empty list, scalar, length mismatch and a bad source value do not | **adopted**: qualify UR-5a by refusal kind to what the code says (no text changes in code) |
| O-m1 | Opus | minor | the value trim in `key_values` is untested (`addr= 192.168.10.2` would be refused without it) | **adopted**: one admitted case in the compound-hint test and one mutation row (remove the trim) |
| O-m2 | Opus | minor | UR-7f states "the X300 derives its PPS from its reference" as fact | **adopted**: drop the reason from the rule text; the decision record says it is INFERRED; the bench item D2 list gets "internal/internal: two edges one second apart on the reference" at landing (orchestrator) |
| O-m4 | Opus | minor | the nine-pair N = 2 epoch table is in `authority.rs` and `fake.rs`; `ur_07_the_epoch_of_two_devices_is_pps` is misnamed | **adopted**: keep one N = 2 table with `set_by` (in `fake.rs`, which also rehearses `expected_epoch`); remove the `authority.rs` unit table; fold `ur_07_the_epoch_of_two_devices_is_pps` into it and retarget N8B3C-28 to the kept test |
| notes | both | — | deviations | accepted as declared (no `reserve_serials`, no `timekeepers` field, no coerce-side RM-39 attribution, extended provider test, compound before serial, UR-7f split, helpers, P04 retired) |

Re-check: none (no major adopted; minor-only fixes add no re-review).

---- 4b-dispositions.md

# 8b-4b — dispositions of the sub-step reviews (Opus high: opus-4b.md; GPT-6.1 Terra high: terra-4b.md), decided by the orchestrator

Full lists at 4b: 4026/4027 (G09 known). Local commit df82249b. No major from either reviewer.

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| T1 | Terra | minor | `N8B4B-11` returns `0`, not the leaves' channel count its name states | **adopted**: the mutant returns the sum of the leaf counts (the tx case: 2 mapped positions vs 3 leaf channels) |
| T2 | Terra | minor | `N8B4B-10` is killed by an index panic on the short-Bundle case before the extra-leaf case is checked | **adopted**: the extra-leaf case first (or its own test), so the refusal itself is what fails |
| O-m1 | Opus | minor | `design/18-uhd-radio.md:159` says `from_selector` | **adopted**: `from_selector_with(selector, n)` |
| O-m2 | Opus | minor | UR-5 test-table row at `design/18-uhd-radio.md:627` still says two devices give "one device for now" | **adopted**: the row says what `from_binding` answers (the follower rule) and what `one_device`/the server still answer |
| O-m3 | Opus | minor | UR-6 at N = 2: all nine pairs accepted, one refusal tested (plan: refusal per pair), not declared | **rejected (recorded)**: the accept loop kills the plan's named mutant (`N8B4B-15`); the refusal is one code path whatever the pair |
| O-m4 | Opus | minor | no rows for the `refused` closure's device index (`provider/mod.rs:298`) and row `i`'s `args`/`serial`/`sources` (`:349-352`) | **adopted**: rows for the device index and for one of the row fields copying device 0 (the smallest set the existing tests kill) |
| deviations | both | — | map unset for an empty direction; `register_serial` signature; no `ur_05_the_n1_texts_are_unchanged`; `clock_source` device 0 until 4d; ur_06 N = 2 tests ~19 s | **accepted**. Check items for 4d: `clock_source` and `rates_checked` per device |

Re-check: none (minor-only).

---- 4c-dispositions.md

# 8b-4c — dispositions of the sub-step review (GPT-6.1 Terra high alone: terra-4c.md; tests-only sub-step), decided by the orchestrator

Full lists at 4c: 4031/4032 (G09 known). Local commit e33c2648.

| # | Sev | Finding | Disposition |
|---|---|---|---|
| 1 | major | the no-PPS test builds `DeviceAuthority` directly, so an assembly that hands the Authority device 0 only would pass | **adopted**: go through the assembly path (`assembly_on` returns the Authority's error instead of unwrapping; the test asserts the refusal names device 1). The server path itself is 4e's |
| 2 | major | call order does not prove one PPS edge (an arm of device 1 one edge later with the value +1 s passes) | **adopted**: `Tagged` records each `set_time_next_pps`'s manual-clock instant and value; the tests assert both arms lie between the same two edges and carry the same value (chain, distributor, reference-only) |
| 3 | major | the T0 check converts with the stream's SampleClock without checking the map is on that clock | **adopted**: assert `map.domain` is the selected SampleClock's domain and compare the full rational ratio |
| 4 | minor | `set_sources` arguments not checked | **adopted**: assert each fake's recorded sources |
| 5 | minor | the validate refusal checks three calls, not every device call | **adopted**: the whole call-log delta across validate is empty |
| notes | — | macro upkeep (a defaulted trait method could be skipped silently); design `*Test:*` lines | noted; no change |

Re-check: Terra alone on the fix (test-only, small).

## Re-check (Terra alone, terra-4c-recheck.md): findings 1, 3, 4 closed; 2 closed with a limit; 5 partly
| # | Sev | Finding | Disposition |
|---|---|---|---|
| R1 | minor | the call-log delta misses read-only queries the fake does not log (`channels`, `front_end`, `master_clock_rate`) | **adopted (wording)**: the test and its `*Test:*`/spec wording claim "no logged device call (no configuration, open or stream call)"; read-only queries during validation change no device. Done at the start of 4d |
| R2 | minor | `Tagged` samples the clock before the inner fake does, so the recorded instant can precede the edge the fake used | **adopted**: compare the instant the fake itself used (its own arm record) by whole second. Done at the start of 4d |
Minor-only: no further re-check.

---- 4d-dispositions.md

# 8b-4d — dispositions of the sub-step reviews (Opus high: opus-4d.md; GPT-6.1 Terra high: terra-4d.md), decided by the orchestrator

Full lists at 4d: 4050/4051 (G09 known). Local commit on work/8b4 (8b-4d).

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| T-M | Terra (Opus n1) | major | the clock poll can call a leaf after another owner publishes the loss (no gate, no re-check between its reads) | **filed as #129 (pre-existing, outside 8b-4)**: the window exists at N = 1; 4d repeats it per device without widening it. Labels bug, area:session-lifecycle, phase:8b. Not fixed in 8b-4 |
| O-M1 | Opus | major | no N ≥ 2 test goes through `start()`; a `start()` that hands `Control` only device 0's monitored flag passes every test | **adopted**: one end-to-end test on two fakes through `start()` (device 1 unlocked → one `clock_lost` row naming device 1, through the real uhd-control loop on the manual clock) and a mutation row on that argument |
| T-m1 | Terra | minor | `Control::new` starts the poller's clock before the threads start (before: inside `run`), so a delayed start makes the first poll immediate; poll tests call `poll()` directly | **adopted**: the poller starts when `run` starts, as before; the O-M1 test drives the real loop; a test with a delayed start (first poll one period after `run` begins) |
| T-m2 | Terra | minor | UR-14 promises an exact 500 ms per device; UR-13/UR-14 remain multi-topic | **adopted**: state the scheduling rule (one device per turn at period/N from the last turn; a late turn is not caught up) instead of an exact interval; split the changed UR-13/UR-14 paragraphs one topic per rule |
| T-m3, O-m7 | both | minor | the T3 test lacks the planned older ACK followed by a fresh ACK | **adopted** |
| O-m1 | Opus | minor | the monitored rule is written twice (`monitored()` and `arm`'s filter) | **adopted**: `arm` calls `monitored()` |
| O-m2 | Opus | minor | the poll tests' 25 ms rounding absorbs real time (a wall-clock dependence) | **adopted**: no real-time slack — hold the manual clock with a participant (or equivalent) so the instants are exact |
| O-m3 | Opus | minor | `time_read_failed {device, error}` only in *Changes* | **adopted**: in the rule |
| O-m4 | Opus | minor | UR-16's tests listed under UR-29 | **adopted**: under UR-16 |
| O-m5 | Opus | minor | "store the rate before releasing the gate" pinned only by chance | **adopted (record)**: pinned by inspection only; no row (a race row would be a flaky kill) — recorded here |
| O-m6 | Opus | minor | `RecSpy` lost its doc comment | **adopted** |
| O-m8 | Opus | minor | the N = 2 loss test calls `publish_loss` directly, not via device 1's `rx_recv` | **adopted**: drive the loss from device 1's `rx_recv` |
| notes | both | — | stop tests with stub threads observe the real join order (the order lives in `stop`); chain cases; silence split | accepted |

Re-check after the fix: Opus high + Terra high side by side (risky sub-step), narrow to the fix and its neighbours.

## Re-check round 1 (Opus high: opus-4d-recheck.md; Terra high: terra-4d-recheck.md)
Closed: O-M1, T-m1 (production), T-m3/O-m7, O-m1, O-m3, O-m4, O-m6, O-m8. Open:

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| R-O1 | Opus | major | `ur_27_n1_polls_every_500_ms_as_before` and `ur_27_the_poll_alternates_devices_each_every_500_ms` fail on correct code: the test clock runs at real speed until `drive()` holds it, and the tests assert absolute instants (501 vs 500 ms; 2 failures in ~95 runs on an idle host). The removed 25 ms slack hid it | **adopted**: no real-time dependence at all — the test holds the manual clock from before `Control::new` (or measures from the instant read right after it, with the clock held), so instants are exact; the poll tests run 200 times. Mechanism: `mech:wall-clock-test-oracle` (a review finding; counted at landing) |
| R-T1, R-O3 | both | major / minor | `ur_14_the_first_turn_is_one_period_after_run_begins` waits without a bound (a loop that never polls hangs it); it pins only "not early", and `begun` is read before the thread starts | **adopted**: bounded waits that fail on their assertion; the first turn is asserted at exactly one period after `run` begins (read inside the thread's start, on the held clock) |
| R-T3, R-O-m1 | both | minor | UR-14 "never closer than 500 ms" false by ns at N = 3 (integer division); UR-27/UR-29 still say "every 500 ms"; `Poller` doc says "every CHECK" | **adopted**: state the rule as code does (period = ⌊500 ms / N⌋, one device per turn, a late turn not caught up, reads may delay it) consistently in UR-14, UR-27, UR-29 and the doc |
| R-T4, R-O-m2 | both | minor | UR-13 and UR-14 only split into lines under one id each | **adopted**: lettered sub-rules (new ids; existing ids unchanged), one topic each, each with its `*Test:*` line, for the topics 4d changed |
| R-O-m4 | Opus | minor | the poller's start instant set in two places (`control.rs:267`, `:274`) | **adopted**: one place (`run`) |
| rows | Opus | note | N8B4D-6, -20, -21, -22 not run after the fix | run with the round's rows |

Re-check after this round: Terra alone (test and spec text only).

## Re-check round 2 (Terra alone: terra-4d-recheck2.md): R-O1, R-T4, R-O-m4 closed; minors only
| # | Sev | Finding | Disposition |
|---|---|---|---|
| R2-1 | minor | the first-turn test can still hang if the control thread spins while busy (the manual clock stops) | **adopted**: a real-time outer bound on the test's waits (the bound only stops a hang; the verdict stays on the manual clock) — at the start of 4e |
| R2-2 | minor | UR-14a says a read delays the next turn; the poller measures from the start of the previous turn | **adopted (wording)** — at the start of 4e |
| R2-3 | minor | UR-27 says `ref_locked` is read at each turn; the code stops after the first unlocked result | **adopted (wording)** — at the start of 4e |
Minor-only: no further re-check. 4d closed.

---- 4e-dispositions.md

# 8b-4e — dispositions of the sub-step reviews (Opus high: opus-4e.md; GPT-6.1 Terra high: terra-4e.md), decided by the orchestrator unless marked owner

Full lists at 4e: 4064/4065 (G09 known). No major from either reviewer. RM-39 with `initial` returning `Ended`/`Failed { Validate }` is the existing path for every `initial` refused at Validate (`lib.rs:286-303`, `protocol.rs:1829-1845`): no owner question.

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| T1, O-m6, O-m7 | both | minor | spec text: EA-7's three-argument `assemble`; EA-7a "every UHD binding gets a UHD Authority"; UR-5h find for every N >= 2 runtime (a test embedding without a finder skips it); UR-5i "every element is found" false at N = 1; EA-7a repeats UR-5h and mixes RM-39; texts still saying "one device per Run" | **adopted**: qualify to the code; split by topic; fix every stale "one device" text Opus m7 lists |
| T2, O-m5 | both | minor | N8B4E-2 is the same mutant as N8B2B-14 and is killed by the layout refusal before the follower-order fault shows | **adopted**: retire N8B4E-2; rewrite N8B2B-14 (or one row) so the mutant keeps a valid two-device layout and defers the follower refusal until after the open, killed by the trace assertion |
| T3 | Terra | minor | no server case for 33 devices / 65 rx elements (zero finds and opens); no case where the second pass fails for another, terminal reason | **adopted**: both cases |
| O-m1 | Opus | minor | the binary's N >= 2 find arm and the found-vs-actual serial on real UHD never run (gate or bench); `(None, None) => None` survives | **adopted (bench)**: one N = 2 server connect at the next bench, printing `uhd_find`'s strings (orchestrator adds it to `plan/phase8/bench.md` at landing); the scripted pair tests are its rehearsal. No code change |
| O-m2 | Opus | minor | the serial-mismatch refusal lacks `Rejected: UR-5:` | **owner (2026-12-03): recommended adopted** — `EA-7: <binding>: Rejected: UR-5: device <i>: the opened device's serial is <actual> but the find named <found>`; UR-5h's text to match |
| O-m3 | Opus | minor | a count-read failure in `Bundle::new` loses its device at N >= 2 | **adopted**: name the device |
| O-m4 | Opus | minor | two refusal tests do not assert the release; two reopen properties have no row | **adopted**: assert the release (`Weak` dead); add the two rows |

Re-check: none (no major; minor-only).

---- 4f-dispositions.md

# 8b-4f — dispositions (decided by the orchestrator)

Reviews: opus-4f.md (Opus high), terra-4f.md (GPT-6.1 Terra high). Commit under review a2b372ea.

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| F1 | Opus M1 = Terra M2 | major | `Run` with `Declared::default()` panics on any end other than Completed / client stop (run.rs:74-80, 184-216): a lost device, unlocked clock or arm refusal gives no `VERDICT bundle` line; the helper's "did not start"/"Run ended" branches are dead. | Adopted. `Expect::Any` (or the equivalent) so the helper classifies; the termination check tightened to a client stop only (`Stopped { cause: Client {} }`), so a device lost after its first blocks is INCONCLUSIVE, not PASS. Rehearsal: device 1 lost after T0 → INCONCLUSIVE with a `VERDICT` line. Row on the tightened check. |
| F2 | Terra M1 | major | `layout_of`/`board_of` unwrap/expect device reads: a front-end read error after open panics with no verdict. | Adopted. The helper's discovery returns the error as INCONCLUSIVE (a fallible variant used by the helper; existing callers keep their panic). Rehearsal: a front-end read failure on device 1 → INCONCLUSIVE. |
| F3 | Opus m1 = Terra M4 | major (test power) | Rehearsals never discriminate the per-device clock/recorder choice or the conversion term: every first block is at sample 0. `rec{i}`→`rec0`, `s{i}`→`s0`, `* num / den`→0 all survive. | Adopted. End-to-end rehearsal where device 1's first block is late (e.g. `FakeFault::LateStart` on device 1) → FAIL naming device 1; if the fakes allow, a different rate per device. Rows: the conversion term, and the stream/recorder index. |
| F4 | Terra M3 | minor | `tx_opens` counts retained probe rows; the trace stops at 65 536 rows, so a later `tx_open` could be missed. | Adopted (minor: a tx open would come at setup, long before the limit). Smallest fix: a truncated trace makes the TX check unable to clear → INCONCLUSIVE, or a count not bounded by the trace; implementer's choice, no new mechanism beyond that. |
| F5 | Terra minor | minor | After a `tx_open`, an early exit (assembly/Run error) returns INCONCLUSIVE before `judge` sees the TX open. | Adopted: any exit after the probes exist checks the tx opens first; a tx open is FAIL on every path. Extend the TX rehearsal with an exit before judge. |
| F6 | Opus m2 | minor | `design/18-uhd-radio.md:7` "Not in scope: A second device per Run" and `:926` (Deferred) contradict UR-4/UR-5h. | Adopted. |
| F7 | Opus m3 = Terra minor | minor | `design/16-easy-api.md:118` example "an internal source" (internal/internal at ≥ 2 devices is Pps); `python/ezsdr/session.py:717-719` docstring states the old rule. | Adopted: both say the UR-7f rule; examples true. |
| F8 | Opus m5 | minor | UR-34 text omits INCONCLUSIVE causes (Bundle::new refusal, no receive channel, Run did not start / ended other than by the client, no start instant, a discovery error). | Adopted: one sentence covering device-call errors and a Run that does not complete. |
| F9 | Opus m4 | minor | The server's open loop (`catalogue.rs open_devices`) copied in `bundle.rs:118-131`. | Rejected: the decisions are shared already (`identify`, `distinct_serials`, `open_args`); what remains is a loop with different error mapping (EA-7 texts vs INCONCLUSIVE + probes). The server path's hardware check is the bench N = 2 connect (4e O-m1). A shared function would add an error enum for ten lines. |
| N1 | Opus note | note | Doc comment at `bundle.rs:21` on the wrong item. | Fix with the round. |
| N2 | Opus note | note | A PASS shows each device started at T0 by its own clock, not that the two are aligned. | Bench README wording at the bench; nothing in code. |
| N3 | Opus note | note | One frequency for both devices. | Accepted (OBX/UBX pair). |

## Re-check (opus-4f-recheck.md, terra-4f-recheck.md) on c13e1f2c — decided by the orchestrator

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| R1 | Opus M1 | major | A stream that never starts on one device ends INCONCLUSIVE (`Stopped{Policy{DEVICE_LOST}}` from UR-29's silence monitor ~1 s after T0), so `judge`'s no-block FAIL is never reached — the defect the test exists for (a start booked on device 0 only) is booked as a device loss. Introduced by F1. Reproduced with `FakeFault::Silence(ZERO)` on device 1. | Adopted (keep UR-34's "a stream with no block fails"). The helper judges the reading on every end that has one: a first block outside the window is FAIL on any end; a missing block is FAIL when the Run ended by the client's stop or by UR-29's receive-silence loss of that stream's device (recognised from what the Provider records for the loss — its row/event — never from a wall clock); any other end INCONCLUSIVE. Rehearsal: `Silence(ZERO)` on device 1 → FAIL naming device 1. Row on the silence branch. |
| R2 | Opus m1 = Terra 3 | minor | The "lost while receiving" rehearsal loses device 1 ~1.5 s before T0 (no captures), so a loss after the first blocks is not exercised. | Adopted: a rehearsal that loses device 1 by a lost call after both first blocks, asserting both recorders hold a block and the verdict INCONCLUSIVE (the case N8B4F-9 guards). Keep the pre-T0 loss as its own INCONCLUSIVE case if it still adds a distinct path, otherwise retarget it. |
| R3 | Terra 2 | minor | No test distinguishes the unbounded `control_log` from the 65 536-row trace. | Adopted (cheap): the TX rehearsal fills the probe trace past its bound before the `tx_open`; a row that reads the bounded trace instead. |
| R4 | Opus m2 = Terra 1 | minor | `next_pps` example reverses the source relation. | Adopted: "a PPS that does not come from the source of device 0's 10 MHz" (design/16:118, session.py:719). |
| R5 | Opus m3 = Terra 4 | minor | UR-34 omits INCONCLUSIVE causes (no receive channel, unknown board, zero channels, no start instant); "tx_open FAIL on every exit" too wide (a timing-bound panic prints no verdict). | Adopted: UR-34 states the FAIL causes exhaustively and calls every other verdict INCONCLUSIVE; tx_open FAIL "on every exit that prints a verdict". |
| R6 | Opus note | note | 2 MS/s timed start exact at T0 on X310 is INFERRED (no bench record at 2 MS/s). | Bench README for the run that executes `hw_bundle_receive_two_devices`; no code. |

## Re-check 2 (opus-4f-recheck2.md, terra-4f-recheck2.md) on 9253903a — no majors; minor-only, no further re-review (AGENTS §9)

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| S1 | Opus m1 = Terra 1 | minor | UR-34 line 556 "a Run that ended other than by the client's stop …, whatever its blocks" contradicts the FAIL sentence. | Adopted: "with no FAIL above"; PASS condition stated separately. |
| S2 | Opus m2 | minor | `fill_trace` duplicates `ProbeDevice::overfill`. | Adopted: use `overfill`, delete `fill_trace`. |
| S3 | Opus m3 | minor | No row on a missing block after a client stop (`None if d.silent_loss`). | Adopted: one row, killed by the judge table. |
| S4 | Terra 2 | minor | R2 rehearsal's cross-device ordering unsynchronised; the old "while receiving" rehearsal name and comment misleading. | Ordering: rejected — the manual clock orders it (Opus ran 38/38, incl. 18 under 6× load). Name/comment: adopted (the loss is before T0). |
| S5 | Opus n4, n5, n6 | note | `silent_loss` comment; R2 rehearsal could assert `ezsdr.DEVICE_LOST`; docstring wrap. | Adopted (trivial). n2, n3 accepted as they are. |

---- sol-dispositions.md

# 8b-4 — Sol code review dispositions (decided by the orchestrator)

Review: sol-code.md (Sol 6.2 high) on aeb885e9 (`3250af87..aeb885e9`).

| # | Sev | Finding | Disposition |
|---|---|---|---|
| C1 | major | A `lost: true` answer from one leaf makes `Bundle::stamp_error` mark **every** leaf lost (`bundle.rs:63-72`, `:96-98`, `:424-429`); a marked `UhdDevice` is never freed (`uhd.rs:688`), so the healthy sibling's native handle — and its X300 claim — is kept in `KEPT` until the process exits or a later open with the identical `args` reclaims it. UR-5h promises the release of a refused connect's devices; a Run that loses device 1 also leaks device 0. UHD source VERIFIED by Sol (`usrp_c.cpp:215–225`, `x300_impl.cpp:376–387`, `x300_eth_mgr.cpp:143–148`). Through the Python client a refused connect ends the server process, which frees at exit; a protocol client keeping the server open is the case. | Adopted. **Native marking follows the leaf that was lost; the Bundle's own lost state still stops all use.** `stamp_error` and `Bundle::new`'s count failure mark only the leaf that answered `lost`; the Provider's loss marks the leaf of the known device (receive silence: the stream's device; failing time reads: that device; a stamped error: its device) and every leaf only when the device is unknown (a panic). An unmarked leaf's drop keeps its existing check (`answers`, `uhd.rs:688-695`): a sibling on a dead link not yet found is still kept. Spec: UR-2 / UR-29 ("A lost device is never freed") say which leaf. |
| C2 | minor | The bench helper reads a continuity map's index through `map.domain` without checking it is the selected stream's clock domain (`tests/common/bundle.rs:233`). | Adopted: a map not on its stream's clock is not that stream's first block (FAIL naming the device, or INCONCLUSIVE — implementer's choice, stated in UR-34); a rehearsal if the fakes can produce it cheaply, else a `judge`-level case. |
| C3 | minor | A follower's non-loss rate-read error at arm: the refusal drops the device index and the Manifest says `device[1].rates_checked.rx = true` (`core.rs:1177`, `mod.rs:709`); a failing `ref_locked` read at arm likewise drops the index from the refusal. | Adopted: the refusal names the device through `at_device` (N = 1 texts unchanged); a failed read is not a comparison (`rates_checked` false for it); a grid mismatch stays a comparison. Tests for both at N = 2. |
| C4 | minor | RM-30 enumerates RM-31/RM-32 but `violations` also calls RM-39 (`design/07-radio-model.md:334`, `channels.rs:619`); UR-27/UR-29 say a failed reference read only records `ref_locked_failed` while the `lost: true` branch publishes `DEVICE_LOST` (`control.rs:706`). | Adopted (text). |
| C5 | minor | Rows overstate: N8B4D-21 disables the poll rather than "uses the construction instant"; N8B2B-13 and phase7/R09 collapse the list to one element so at N ≥ 2 the length check fires first; N8B4E-7 also drops the first pass's serial check. | Adopted: retarget so each mutates exactly what its name says (or rename to what it does). |
| — | notes | Physical skew within the PPS check's tolerance is not modelled (INFERRED, agreed with 4f's reading of a bench PASS as local timing on both devices); Sol agrees with the 4a/4b/4f rejections and the plan overrides. | Accepted; bench README wording. |

## Re-check of 282f7006 (opus-sol-recheck.md, terra-sol-recheck.md) — decided by the orchestrator

| # | Source | Sev | Finding | Disposition |
|---|---|---|---|---|
| Q1 | Opus M1 | major | The C1 fix reverses **F2**, an owner decision (`plan/phase8b/01-device-bundle.md:6,16`, owner "F2：「okです」" at `:354`; reason Fable M3, `plan/phase8b/reviews/01-device-bundle-fable.md:49-55`): any device's loss marks every handle and keeps it to the process end. Per-leaf marking frees the healthy sibling at the Run's end while its continuous RX was never stopped; a link that drops again during that teardown throws from a UHD destructor and aborts the process before the Manifest is written (KL-2's promise broken at N ≥ 2). | **Adopted; C1 is re-decided as rejected and its code reverted.** I should have checked the plan before adopting C1. Sol's case, a healthy handle kept after a refused connect, does not reach a user of the Python client: a refused `connect` ends the server process (`python/ezsdr/_client.py`; one Session per server process), and the OS releases the claim. A protocol client that keeps a refused server open keeps the claim until it closes that server, or reclaims the handle with a same-`args` connect in that process. That is F2's accepted cost; the owner is told in one line and may reopen F2. Revert per-leaf marking (`mark_lost_of`, the per-leaf flags, `stamp_error`, `Bundle::new`'s count loss, `device_lost_locked`), the three test renames (remove them from `4a-fix-renames.txt`) and rows N8B4G-1…5. UR-5h states that the dropped devices of a refusal after a loss stay held to the process end (UR-29, KL-2). C2–C5 and the open-refusal naming stay. |
| Q2 | Opus m1 | minor | UR-2 still says every leaf is marked. | True again after the revert; the Changes row must not claim the reversal. |
| Q3 | Opus m2 = Terra 1 | minor | UR-29 still says a failing `ref_locked` read is only recorded; uhd-control's lost read publishes `DEVICE_LOST` (`control.rs:706`). | Adopted: qualify it as a non-loss read and list the lost read among UR-29's sources. |
| Q4 | Terra 2 | minor | UR-29's "the other devices are released" contradicts marking every leaf. | Resolved by the revert; that sentence goes. |
| Q5 | Opus m3 | minor | UR-30's `rates_checked` false cases omit a failed non-loss read. That read is no longer kept as the outcome, which also changes N = 1: the next open reads again. UR-13c says "read once". | Adopted (text, and say so for N = 1). |
| Q6 | Opus m4 | minor | Flush refusals already prefixed `UR-13:` (`core.rs:857, 1329, 1504`) pass `open_refusal` (`mod.rs:246-248`) unnamed at N ≥ 2; `unwrap_or(0)` names device 0 for an error with no index. | Adopted: name every arm open refusal at N ≥ 2 when its device is known, insert the name after a `UR-13:` prefix, and add no name when the device is unknown (no `unwrap_or(0)`). One N = 2 test of a non-lost open failure on device 1. N8B4G-10 renamed to what it mutates. |
| — | Opus note | note | Freeing a healthy X3xx with a running stream has never run on hardware. | Moot after the revert. |

---- kl-decisions.md

# 8b-4 KL decisions (owner, one at a time)
- 2026-12-02 D-2: owner "ok" to the new entry KL-49 "A radio over several USRPs ends when any one of them is lost" (text as proposed in chat; Symptom/When/Workaround/Evidence/Status). Rejected: a paragraph in KL-2.
- 2026-12-02 m1: owner "ok" — one Symptom sentence added to KL-49 (healthy devices' streams wait; Stop ~3 s; rejected names their threads detached; streamers open until exit). Rejected: separate entry; per-device gate (§3.3).
- 2026-12-02 F1: owner "ok" — new KL-50 "The sample offset between the devices of one radio is set by the wiring, and is not checked" (bench numbers star 0/10, chain -2 x8 +3 x1 -10 x1; other-10MHz follower undetected INFERRED). Rejected: no numbers; -2 as a value.
- 2026-12-02 m5: owner "ok" — new KL-51 "Separate Sessions that share a reference through a daisy chain disturb each other". Rejected: omit; fold into KL-50.
- 2026-12-02 m5 CORRECTION raised: KL-51 said the follower effect was untried; bench 2026-11-30-8b0 S5a measured it (lock lost ~577-583 ms after source open, relock 31-3279 ms, 10/10) and S5b (follower opened first: open ok, ref_locked=0). Corrected text sent to owner for confirmation.
- 2026-12-02 m5 corrected KL-51 text: owner "了解です，okです" (S5a measured, S5b; connect failure INFERRED).
- 2026-12-02 m6: owner "ok" — added to KL-1 (Symptom/When/Workaround/Evidence lines: serial open, follower lock 0.04-0.17 s mostly, 9-24 s in 3/10 chain; 1-1-0.96^N ~8% at N=2 INFERRED; reopen opens all). Rejected: new entry; omit 0.96^N.
- 2026-12-02 touch-ups: owner "ok" — KL-2 When (+any device, KL-49); KL-6 When (Run on external ref, several USRPs) + Status (D1 20/20 on two X300s, N=1 external PPS pending); KL-15 Symptom (+several USRPs). All KL texts for 8b-4 decided; orchestrator writes them at landing.
- OWNER M4: admit all device-0 source pairs; epoch pps iff edge-set and (time internal or time==clock), else arbitrary (all N); KL-6 lists untried; no warning.

## O2 (owner, 2026-12-02)
The follower refusal stays one text, as implemented in 4a: "UR-5: device {i}'s `{key}` is `{value}`; a device after the first must be `external` for both sources, so that it shares device 0's reference and PPS. Devices that do not share them belong in separate Sessions". The owner asked whether sharing only 10 MHz or only PPS is refused: yes (D-4, decided 2026-11-2x "推奨で良いです"); answer given with reasons; the owner confirmed it stands (2026-12-02: "別セッションを立てればよいという回避策があるので，それでよいです").
- 2026-12-03 O-m2 (8b-4e): serial-mismatch refusal text 'EA-7: <binding>: Rejected: UR-5: device <i>: the opened device's serial is <actual> but the find named <found>' (owner ok).
