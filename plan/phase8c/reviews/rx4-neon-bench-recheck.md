### Part A (`PROVE.diff`) — Expected failure scenarios & code check

#### Failure scenarios expected before checking
1. **Mid-burst acceptance / wrong decimation:** `prove` accepts `fullness == samples * 4` on the first poll that matches, before the radio's `samples * n` command has actually ended, leaving the radio streaming extra packets after `arm()` returns.
2. **Pre-`replay_open` rate lost on `commit()`:** `prepare()` configures the DDC rate before `arm()` calls `replay_open` (`connect` + `graph_->commit()`). If UHD resets or alters DDC decimation on `commit()`, `prove()` either fails or trips scenario 1.
3. **Healthy port falsely refused:** slow host scheduling (`rx_start_local` arriving late, or OS pause across `STEP`), two ports at very different decimations (e.g. D=1 and D=2040), or a second device (`device = 1`, whose layout channel index differs from its local port).
4. **Failure / loss / stalled device clock at each new call:** rollback misses a running radio, hangs on a frozen clock, calls the device after a loss, or leaves an unconfirmed port.
5. **Residue left for zero write, first segment, or TX-only / host radios:** DRAM overlap with `dram.zero` or TX shares, words left in the port's input, stale `LATE_COMMAND`/`OVERFLOW` reports leaking into `core.rec` or the first segment, or unwanted calls on TX-only / host radios.
6. **Odd head loss in the Fake:** `head_loss` of 1 sample (or any odd count) padded back to a whole word inside `emit()`, masking shortness.
7. **`spare_first` silently neutering older overrun tests:** an existing `FakeFault::ReplayRecordOverrun` test that never runs `arm()` (or hits command 1) passes without firing its overrun.
8. **Unproved receive channel joining a stream mid-Run:** a channel with `stream = -1` at `arm()` is skipped by `prove()` and later attached to a stream, delivering shifted samples.
9. **Spec / KL drift:** UR-13d or KL-60 omits a constraint, states something unverified as fact, or mismatches the code.

#### Checks against the code (questions 1–6)
1. **Accepting bad / refusing healthy:**
   - **Bad port accepted (see Major M1 below):** In `arm.rs`, `prove` removes a port as soon as `fullness_local(port) == samples * 4` without checking that the commanded burst (`at + samples * n`) has ended. A port running at a smaller decimation (e.g. `FakeFault::ReplayHalfDecimation`) hits `samples * 4` mid-command and `prove` returns `Ok(())` while the radio is still streaming.
   - **Healthy port:**
     - *Slow host:* `let late = call.now()? >= until;` is evaluated before reading `fullness_local`, so a pause during `host.sleep(STEP)` still sees the finished `samples * 4` and succeeds. A late `rx_start_local` (past `at`) triggers `LATE_COMMAND`, waits until `until`, drops the report, stops/sweeps, and retries up to 4 times (`rx4_p07`).
     - *Two ports with different decimations:* `until` takes `max` over all ports in `short`; the faster port leaves `short` once full while the slower port finishes, and if only one is short it is stopped, swept, and retried alone. (Untested with mixed decimations — see m4.)
     - *Second device:* `arm.rs` maps `core.rx_ports_of(device)`'s layout channel number against `rx` streams while indexing `dram.shares[first + i]` and `ReplayCall::new(core, device)` with the device's local port `first + i`. Multi-device refusal formats `device <i>` via `stuck(device, ...)` + `open_refusal` (`mod.rs`).
2. **Failure, loss, or stalled clock at every new call:**
   - Every call in `prove` (`record_local`, `now`, `rx_start_local`, `fullness_local`, `poll`, `rx_stop`, inner `sweep`) goes through `ReplayCall`.
   - On a **loss**, `steps`'s `fail` publishes the loss (`core.is_lost() == true`), `arm()` skips rollback, and no device call follows (`rx3_d08` covers every call in `restarting_rig`, which exercises a retry too).
   - On a **non-loss failure** (or hitting `PRIME_ATTEMPTS = 4`), `rollback` calls `rx_stop(None)` (stopping all radios, including any partially commanded or still-running proving radio), `stop_local` on every port, and `settle` (`rx3_d09`).
   - On a **stalled device clock**, `stall = host.now() + (until - now) + STALL_MARGIN` bounds the wait loop (`unstalled`), the inner `sweep` uses the host clock (`SWEEP_BOUND = 1 s`), and rollback's `settle` is also bounded by `STALL_MARGIN` (`rx4_p06`, `rx3_d05b`). No hang.
3. **What the proving record leaves behind:**
   - *DRAM & zero write:* writes `samples * 4` bytes into `dram.shares[first + i]`, strictly below `dram.zero` and disjoint from TX shares; `zero_write` runs after `prove` on `tx[0]` untouched.
   - *Port state & first segment:* leaves `offset = share.start`, `bytes = share.len`, `fullness = samples * 4`, and empty input (since `spp * 4` is a whole multiple of `word_bytes` and `samples * 4 <= share.len`). The first segment's `ReplayRx::begin()` calls `record_local` on its span, resetting fullness to 0.
   - *Reports:* `drop(call.poll()?)` runs at the end of every attempt (so any report from an attempt's `rx_stop`/inner `sweep` is drained on the next attempt, or by `rollback`'s `settle` on attempt 4); nothing reaches `core.rec` (`async` rows or `stats`).
   - *Radio command:* finished on a healthy port (except Major M1 below).
   - *TX-only / host radios:* TX-only has empty `rx_ports_of(device)` -> `short` is empty -> zero calls (`rx4_p04`); host radio skips `replay::arm::arm` entirely (`mod.rs`).
4. **`spare_first` and older tests:**
   - Audited all 10 call sites of `FakeFault::ReplayRecordOverrun` in the repo (`rx_tests.rs`: `rx4_b16` ×3, `rx4_c04`, `rx4_c09`, `rx4_m01`, `rx4_c14`, `rx4_c15`; `parity.rs`: `rp_r_s8`, `rp_r_s20`). Every one goes through `arm()` (command 1 is `prove()`, spared) and executes its segment as command 2 (even `rx4_b16`'s late-command subcase keeps `commands == 1` on the late command, so the reissue is command 2). All except `rx4_c15`'s `"tails"` subcase directly assert shortened sample counts or `RX_OVERFLOW` that would fail if the overrun did not fire; `rx4_c15` does fire on command 2, though see m4 about pinning it. No older test silently stopped testing what it names.
5. **Unproved receive channels joining later:**
   - **No.** `radio.{rx,tx}.c.stream` has `update_class: None` (`lib.rs`, RM-27), so both the Kernel (RS-52, SB-16) and the Provider's `staging.set` (`control.rs`) refuse any runtime change to stream membership. A channel with `stream = -1` at `arm()` can never join a stream in that Run, so a user cannot get shifted samples from it.
6. **UR-13d and KL-60:**
   - Mostly accurate and clear to users; see minors m1 and m3 below for a missing `INFERRED` tag on `prepare`'s rate surviving `commit()`, a stale parenthetical list in UR-13d, and KL-60's `Status`/`Evidence` lines.

---

### Part B (`BENCH-FIX.diff` & `dispositions.md` "bench の直し")

- **M1 (declined for product):** **The reason is right.** On an X300, words stay stuck behind Replay only when Replay stops accepting input (`tready = 0`), which happens when the record range fills (`fullness == range > 0`), never on an empty open range (`fullness == 0`). Even if transient DDR3 contention stalled writes on an open range, any buffered upstream words drain into DRAM in microseconds once DDR3 is free — long before `reread` checks at `2·w_r + w_r` (9–72 ms) — so they would appear as `fullness > 0` rather than staying invisible until a second `record()`. Fixing the Fake (`fake_replay_rx.rs`, `end > 0`) with `rx4_a03` and `RX4-136` removes the impossible state cleanly.
- **M2 (`shift` search range):** Fixed (`rx_replay.rs` searches `-allow..=allow`, tested at shift 130 in `rehearsal_hw_8c_rx_replay_marker_alignment`).
- **M3 (Fake `restart` delay + test):** Fixed (`fake_replay_rx.rs`, `rx4_a03` tests both `record` and `restart`, `RX4-135`).
- **m4 & m5 (KL-64 formula, UR-17 sweep window, `rx3_d01` window edge, `rig_of` clock hold):** All cleanly fixed.

**Part B verdict: PASS.**

---

### Findings (Part A)

#### Major

- **M1 — `prove()` accepts `fullness == samples * 4` before the radio command ends, leaving a faster-decimating radio streaming after `arm()`**
  - **Where:** `arm.rs:208-210`, `arm.rs:237-259`
  - **Failing sequence:** Configure a receive Replay stream at `n = 200` (1 MS/s) or `n = 2040` (~98 kS/s) while the actual DDC runs at half decimation (`d = 100` or `1020`, e.g. `FakeFault::ReplayHalfDecimation`, or if `ezsdr_replay_build`'s `commit()` alters the DDC rate). `prove()` commands `4064 * 200 = 812 800` radio samples (4.064 ms). At `d = 100`, the radio/DDC emits 4 packets of 2 032 samples: packet 2 lands at `at + 2.0315 ms` (`fullness == 4064 * 4 == samples * 4`), and packet 3 does not land until `at + 3.0475 ms` (a 1.016 ms plateau, longer than `STEP = 1 ms`; 10.36 ms at `n = 2040, d = 1020`). Because the poll loop removes a port the instant `fullness_local == samples * 4` without checking whether `now >= at + samples * n`, a poll lands in that plateau, removes the port from `short`, and returns `Ok(())` while the radio is still streaming packets 3 and 4 into the Replay port. This contradicts `arm.rs:209` ("were it another, no count would be whole") and leaves an active radio command and trailing words behind for the first segment.
  - **Fix:** Compute each port's command end `end = at.saturating_add(samples as i64 * n)` alongside `until`. In the poll loop, read `let now = call.now()?;` once and only remove a port when `now >= end && call.fullness_local(port)? == samples * 4` (if `now >= until`, still break and retry/refuse). On a healthy port at decimation `n`, the last sample cannot land before `at + (samples - 1) * n`, so waiting for `now >= end` adds at most one `STEP` (0 ms on hardware) while ensuring the radio has finished before accepting the count. Add a test with `FakeFault::ReplayHalfDecimation` asserting `arm()` refuses (and stops the radio) rather than returning `Ok(())`.

#### minor

- **m1 — Pre-`replay_open` rate surviving `ezsdr_replay_build` (`commit()`) is unverified on hardware and not tagged `INFERRED`**
  - **Where:** `arm.rs:208-210`, `18-uhd-radio.md:366`
  - **Failing sequence:** Every previous bench path (`smoke_rx_roundtrip` at `replay_smoke.rs:230`, `measure` at `rx_replay.rs:437`, and `ReplayRx::begin()`'s `owner_configure_only`) applied `uhd_usrp_set_rx_rate` *after* `replay_open`. `prove()` is the first path to rely on `prepare()`'s pre-`replay_open` rate surviving `ezsdr_replay_build`'s `connect(Radio -> DDC -> Replay)` + `graph_->commit()`.
  - **Fix:** Tag that assumption `INFERRED` in `arm.rs:209` and UR-13d until verified on the X300 bench (at D = 1, 200, 2040).
- **m2 — `FakeFault::ReplayRecordHeadLoss` pads odd counts per packet inside `emit()`, masking a 1-sample head loss**
  - **Where:** `fake_replay_rx.rs:242-249`
  - **Failing sequence:** With `FakeFault::ReplayRecordHeadLoss(0, 1)` (on a 2-sample word), packet 1 drains 1 sample (2 032 -> 2 031) and is immediately resized back to 2 032 by `packet.resize(...)`, duplicating its last sample mid-record and yielding full `4064 * 4` bytes on attempt 1 (so `prove()` does not detect a short count, though attempt 1 still consumes the 1 lost sample; for odd `n >= 3` like 3, it shortens fullness by 2 instead of 3 and duplicates a mid-record sample).
  - **Fix:** Only pad an odd `packet` to a word when it ends the command (`end == capture.n`, overrun, or stop), letting `RxLine::land()` pack words naturally across intermediate packets.
- **m3 — UR-13d stall-wait list and KL-60 `Status`/`Evidence` omit the new case**
  - **Where:** `18-uhd-radio.md:371`, `KNOWN_LIMITATIONS.md:48-49`
  - **Failing sequence:** UR-13d line 371 lists `(the settle, the zero region's landing, the acknowledgements)` without `the proving`. KL-60's `Status` says the device keeps streaming "to the ended process" (true for host receive, not `rx_replay` recording into DRAM) and `Evidence` does not mention the 2026-12-23 `rx_replay` kills.
  - **Fix:** Add `the proving` to UR-13d's parenthetical list; in KL-60, add "(or, for `rx_replay`, into the Replay block)" in `Status` and note the 2026-12-23 bench observation in `Evidence`.
- **m4 — Test coverage gaps: mixed-decimation two-port proving and `rx4_c15` `"tails"` pin**
  - **Where:** `arm_tests.rs:1376-1399`, `rx_tests.rs:2796-2799`
  - **Failing sequence:** No test proves two ports at different decimations (e.g. D=1 and D=2040) on one device, and `rx4_c15`'s `"tails"` subcase (`rx_tests.rs:2799`) does not assert `o.states() == ["lost"]`, so a future regression that prevented `ReplayRecordOverrun(0, 4_000)` from firing would let `"tails"` pass without hitting `rx_replay_before_tails`.
  - **Fix:** Add a two-stream mixed-decimation case to `rx4_p03` (or `rx4_p05`) with `ReplayRecordHeadLoss` on one port, and assert `o.states() == ["lost"]` in `rx4_c15`'s `"tails"` subcase.

**Verdict: FAIL** (Part A has 1 Major — M1; Part B PASS).

*Skipped / risks:* Read-only review (no tests, clippy, or mutation runs executed); whether `ezsdr_replay_build` (`connect` + `graph_->commit()`) preserves `prepare()`'s `uhd_usrp_set_rx_rate` on a real X300 is unchecked without UHD 4.10 source or a bench run.
