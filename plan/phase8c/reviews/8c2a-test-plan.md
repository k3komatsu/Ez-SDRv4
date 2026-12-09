# 8c-2a — test plans (implementer; final revisions)

## Stage plan, rev 3

Rev 1 is `test-plan-rev1.md`. Rev 2 keeps rev 1's structure; where a section is not mentioned in the table below it is as in rev 1 with the amendments of section A applied. No code, spec text or commit; nothing built; no `mutate.py`. Marks: VERIFIED / INFERRED as in rev 1; exact fake timings are model choices unless stated.

## A0. Rev 3 amendments (plan-dispositions.md, "Re-checks of rev 2"; where this section conflicts with a later one, this section wins)

- Stale text: sections 1.5, 1.9, 5, 7, 8, U10 and `rp2_13` are read with these corrections. The FFI guard maps every exception through `error_from_uhd_exception` (plus `boost::exception`), `value_error` (43) for misuse; FIFO-full is only code 1000 from `play`; the `streaming` flags are per call as in the first paragraph of section 1.9 and the `check_with` test `uhd_every_uhd_return_code_is_classified_by_check_with` is updated. Any "(Q6)", "(Q8)" label is a rev-1 residue: open questions Q1-Q3 of rev 2 are accepted as recommended. Row U2 is deleted (compile error); no row may deadlock its test (U13) and `build.rs` carries file-level `rerun-if-changed` for every C++ file.
- Late refill (Opus M1): a later command starts at max(time sent, previous end), with the late-start packet drop when it arrives after the end; new test `rp2_09b`; row 02 retargeted. Starvation = a refill not sent before the computed end.
- Zero region (Opus M2, Neon M2): the Device-level refusal of records into the zero region (`rp2_05b`'s refusal) is deleted; the zero region is uploadable and the guard is the Module's in 8c-2b. `rp2_05b` now pins that a record into any aligned region, the zero region included, is accepted and visible to the other port.
- Connect destination: the fake logs connect's arguments; the slot-to-block mapping is pinned natively in 2a-3 (row U18, `hw_8c_replay_connect` asserts routes via `enumerate_active_connections()`).
- `num_samps == 0` is refused by the Device. The alignment and bounds rule is one Rust function in `src/replay.rs` that the fake and `UhdDevice` both call before any native call.
- `rp2_22` adds "no successor queued" and a STOP at a seam; `rp2_24` includes a zero region of exactly `packet_samples`; `rp2_03` fails by assertion (a `try_lock` probe or the `blocked()` handshake), never by hanging; `rp2_27` states that the fake has no transport latency (looser than the device by B7's ~0.49 ms); UR-3b states the RUNTIME-is-loss flags on the Replay register calls and U9's row is amended; `rp2_u19` needs a third thread in a gated `record`; the recording substitute replaces UHD one call at a time (`config_play`, `issue_stream_cmd`, `record`, `connect_through_blocks`, `get_play_async_metadata`). `rfnoc_graph` thread safety is INFERRED until 8c-3.

## A. Changes from rev 1 (finding -> fix)

| Finding | Fix in rev 2 |
|---|---|
| Sol 1, Neon M2 (one length cannot express a lease) | `ReplayPlay { port, offset_bytes, buffer_bytes, num_samps, at, eob }` = `config_play(offset, buffer, port)` + `issue_stream_cmd(num_samps)` (U1). Device refuses unaligned offset/buffer, zero buffer, `offset + buffer > mem` (checked), and a `num_samps` whose bytes are not a word multiple (3 sc16 samples: UHD truncates to 2 words' worth). New tests `rp2_17`, `rp2_18`; `rp2_08` rewritten (1 000-sample buffer, 1 000 000-sample command, wrap and sub-period seam with distinguishable regions); native-boundary tests pin mode, count, timing, buffer (`rp2_u12`). |
| Sol 2, orchestrator's changed item (starvation tick) | R5: starvation's UNDERFLOW is reported early by a per-rate offset (`FakeReplayConfig.starve_early_ticks`, default 1 342 at 1 MS/s, 814 at 10 MS/s, 1 198 at 200 MS/s; VERIFIED from `bench/2026-12-08-8c-probe2/results/item07b.jsonl`, 30 trials, X300 #1, lease 1 s x 2, one port; other rates INFERRED: nearest listed rate). The log records `queued_after` (commands still queued behind the UNDERFLOW) because 8c-2b classifies by "no successor queued", not by tick. DRAM underflow is a different input (fault, with a successor queued, at any tick including inside the offset window). `rp2_09`, `rp2_26` rewritten; new `rp2_26b`. |
| Sol 3 | Raw reports through native polling: C `poll` fills `{code, port, has_tick, tick}` records in order. New `rp2_19` (stale port-0 UNDERFLOW then fresh port-1 UNDERFLOW before port 0 drains), `rp2_20` extended (missing closing ACK; pending ACK), `rp2_u13` (native poll fidelity). Provider's confirmation/reuse decisions are 8c-2b's. |
| Sol 4, Neon M3 | One sparse backing store per device, record state per port (R1, `rp2_05`, `rp2_05b`): shared zero region uploaded via port 0 and used by port 1; adjacent aligned regions with distinct contents; record into the zero region refused; alignment, non-zero size and checked bounds in fake and C++ (`rp2_u14`). |
| Sol 5, Neon M5 | Lock contract in section 1.9 (which mutex each call takes, order, timeout, short send); `replay_send(port, &[Iq], timeout) -> Result<usize, _>`; `replay_poll` non-blocking and lock-free; barrier tests `rp2_u15`-`u17`. Upload primitives kept (Q2). |
| Sol 6, Neon M9 | Failures injected after acquisition (`rp2_u18`), live refusal vs loss, free/teardown trace, admission race (`rp2_u19`), one-leaf Bundle admission latch and device stamping (`rp2_16` extended; `bundle.rs` tests extended). The `compile_fail` doc-test is dropped (the gate's `uhd-test` does not run doc-tests): witness is a source scan plus `ezsdr_replay_free(ReplayHandle**)` zeroing (`rp2_u06`). |
| Sol 7, Neon M1 | Guard uses `error_from_uhd_exception` and the same arms as `UHD_SAFE_C` (`std::exception` 70, unknown 100, boost arm if the header is present); misuse throws `uhd::value_error` (43). `play` returns QUEUE_FULL only for `op_failed` while the FIFO-space register read says 0; any other `op_failed` (a malformed or failed control response) is a distinct code through the classifier (`rp2_u02`, `rp2_u11`). The classifier contradiction is resolved against `check_with` (`uhd.rs:272`): a Replay call's `streaming` flag is TRUE for `play`, `stop`, `poll`, `send`, `record`, `fullness`, `restart` (so RUNTIME is lost, as for the streamers; INFERRED, B9/8c-3), FALSE for `open`, `info`, `connect` (an EXCEPT there is a refusal; only IO/USB/OS lose). Tests go through the real wrappers. |
| Sol 8 | R3: active and pending counted separately (the dequeue frees a slot); STOP purges only the selected port's pending commands. `rp2_06` rewritten. Depth 32 VERIFIED (Neon minor 4: `axi_fifo_short.v:8,82`). |
| Sol 9, Neon M4 | Recording backend in C++ (`selftest` handle) pins native call order and port arguments: `open, info, stop 0, stop 1`, then connect. `rp2_01` no longer claims STOP precedes the info read (STOP is after discovery, before any connect or use). `rp2_11` asserts destination block and port for a reordered and a B-only layout (slot 0 = A -> Radio#0:0, slot 1 = B -> Radio#1:0, VERIFIED by Neon `x3xx_radio_base.yml:62-84`; Q6 accepted with a native argument test). `hw_8c_replay_connect` uses `rx_open/rx_close`, the DUC rate by `apply(Dir::Tx)` and `time_now`, never `tx_open` on the connected channel (it throws on 4.10, `multi_usrp_rfnoc.cpp:2735-2754`). |
| Neon M6, manual clock | Every manual-clock lib test holds `let _drive = device.host().drive();` and moves time only with `advance_for_test`; `replay_send` releases the fake's state lock around `host.sleep`. No test sleeps or parks off a registered participant. `rp2_03` runs on a participant and asserts the clock stops exactly at start + d (fractional duration chosen so floor != ceil in ticks). |
| Neon M7 | `time_past` is `>=` (`radio_tx_core.v:284`): `at <= now` is late. `rp2_27` and row 15 inverted. |
| Neon M8, Sol Q5 | The drop check fires only for an ordinary unconfirmed teardown; a fake that is `marked_lost` or `gone` drops quietly while playing. `rp2_30` has both cases. |
| Neon minors 1-7, Sol minors | `hw_8c_replay_info_matches_the_mock` becomes a comparison with `ezsdr_radio::replay::plan_dram` (the mock-radio parity stays in `ezsdr-acceptance`, 8c-2c; `ma_03`). The `#[ignore]` literal is `needs a USRP: see plan/phase7/bench.md` (`gz_08`). Mutation rows U1/U4/U6/U7/U12/U13 and `rp2_03`/N1 fixed in section 6. Evidence marks fixed in section 0 (U1, U4, U5, U9, packet size 2 032 from probe2 `item09.jsonl:6`, B7's 20 TimeErrors, item 9 and 7b as cited). F4 asserts the stretch frozen at 20. F4's closure sits in 2a-1 with its rows. `*Test:*` lines name full test functions. GZ-5 is not edited in `plan/phase7` (historical); the normative edit is UR-35 and the spec's scope line. U1 decision row cited at `design/18-uhd-radio.md:628`. `build.rs` emits `rerun-if-changed` for `cpp/replay.cpp` and `cpp/replay.h` and `rerun-if-env-changed` for `CXX`, `UHD_INCLUDE_DIR`, `UHD_LIB_DIR`. `ezsdr_replay_record` calls `record(offset, size, port)` once (which restarts, `replay_block_control.cpp:230`), no 250 ms flush loop (`rp2_u12`). New edge cases: `rp2_08b` (two queued commands with different `(offset, buffer)`), `rp2_24b` (per-port #142 isolation), `rp2_28` (STOP before `at` sets the stale state; EOB command gives an ACK), `rp2_u18` (mid-open loss, unmarked device failing `answers` in drop; the `uhd_usrp_get_time_now` shim is added to `ffi_tests`). "Three provided methods" (`time_last_pps`, `set_time_next_pps`, `host`). |
| Orchestrator's answers | Q1 `c++`; Q2 primitives; Q3 refuse multi-leaf in 2a; Q4 STOP inside open after discovery; Q5 as amended; Q6 slot only with a VERIFIED mapping and a native argument test; Q7 native probes that reach the real guards; Q8 hardware names with rehearsals in 2a. Section 9 is now only what remains open. |

## 0. What the code is now (VERIFIED at `ad4dc1b6`) and what UHD does (re-read, line numbers re-checked)

- `crates/ezsdr-radio-uhd`: `src/device.rs` holds `Device` (`:186`, 28 methods, two provided: `time_last_pps`, `set_time_next_pps`, `host`), `FakeFault` (`:310`), `FakeConfig` (`:430`), `FakeDevice` (`:1114`, state `Fake` at `:1029`, everything a function of `host.now()`, no threads), and its unit tests (`mod tests`, from `:2669`). `src/uhd.rs` (feature `uhd`) holds `UhdDevice` (`:468`), `check_with` (`:272`, the one loss classifier), `Kept`/`reclaim` (`:635`, `:668`), `Drop for UhdDevice` (`:692`: a lost or unanswering device is pushed to `KEPT`, never freed), `mod ffi_tests` (`:1218`). `build.rs` links only. 30 types implement `Device` (grep `impl Device for`), so every new method is provided with a refusing default, as the two PPS calls are.
- The manual host clock (`src/host.rs`) has `advance_for_test` (`:308`, `pub(crate)`, `#[cfg(test)]`, asserts no other participant is busy). A lib unit test drives device time with it and needs no sleep and no thread; this is the plan's one clock tool (mech `wall-clock-test-oracle`). Integration tests under `tests/` cannot call it.
- `po_04_the_lock_gains_no_external_package` (`crates/ezsdr-acceptance/tests/governance.rs:70`) fails if `Cargo.lock` gains a registry package; there is no `cc` in the lock now (GZ-5, PO-4, `plan/phase7/00-overview.md:158,179`; T2's rejected "own C++ shim built with `cc`", `:138`, names a C++ shim as the foreseen additive path for RFNoC and Replay).
- 8c-1 gives the rules the Device tests take expectations from: `ezsdr_radio::replay::{plan_dram, tile_samples, upload_bytes, sub_period_parts, stop_window_ticks, ...}` (`crates/ezsdr-radio/src/replay.rs`).

UHD facts the model copies (all re-read this run unless noted):

| # | Fact | Mark | Source |
|---|---|---|---|
| U1 | `play()` = `config_play(offset, buffer)` then `issue_stream_cmd(num_samps)`: two lengths; a timed command's time goes into a register, the block does not wait | VERIFIED | `replay_block_control.cpp:254-271`, `:480-516`; `replay_block_control.hpp:222-224`, `axis_replay.v:48-50` |
| U2 | `NUM_SAMPS_AND_DONE` and `_AND_MORE` are both FINITE; only `_AND_MORE` sets the no-EOB flag | VERIFIED | `:436-449`, `:488-492` |
| U3 | A non-STOP command with host-cached space 0 re-reads the register and throws `uhd::op_failed("[Replay] Play command queue is full")`; STOP always passes and re-reads the space (the FIFO is cleared) | VERIFIED | `:451-461`, `:508-516` |
| U4 | The command FIFO has 32 entries; a dequeued command frees its slot | VERIFIED (Neon's reading) | `axi_fifo_short.v:8,82` (`space <= 6'd32`), `axis_replay.v:556,879-911` |
| U5 | STOP discards the selected port's pending commands (FIFO clear), makes the memory read in progress the last, and a no-EOB command's last word has no EOB | VERIFIED | `replay_block_control.hpp:519-522`, `axis_replay.v:500-503,883,958-965,1129-1131` (`:1096-1103` is the one-word case) |
| U6 | One 128-entry async queue per BLOCK (not per port), `md.channel` = the port, oldest dropped when full; the only reader is `get_play_async_metadata` | VERIFIED | `replay_block_control.cpp:83,378-382,792-805,835-836` |
| U7 | Radio: a timed packet whose time has passed gives `ERR_TX_LATE_DATA` and `ST_POLICY_WAIT` until the packet's end; an underrun between packets goes to `ST_IDLE`, inside a packet to `ST_POLICY_WAIT`; EOB with `tlast` is ACKed | VERIFIED | `radio_tx_core.v:337-376,396-410` |
| U8 | After a STOP without EOB the next timed play streams at once (#142); a short EOB play, or a graph rebuild, restores it | VERIFIED as behaviour (bench 12-07 evening 5c/5d); mechanism INFERRED (`01-replay.md` §4.6) | bench |
| U9 | `op_failed` maps to `UHD_ERROR_EXCEPT` (47), not IO | VERIFIED (Neon: `exception.hpp:229-245`, `error_c.cpp:18-35`). `play` still gives FIFO-full its own code, and only that case: `op_failed` is also thrown for a failed control response (`ctrlport_endpoint.cpp:650-666`) | |
| U10 | `uhd::exception::code()` is the number `UHD_SAFE_C` returns (`error_from_uhd_exception`); other exceptions give BOOSTEXCEPT 60, STDEXCEPT 70, UNKNOWN 100 | VERIFIED | `uhd/error.h:23-66,89-104` |
| U11 | Behind a STOP, 66 560 samples (ep0 ingress 65 536 + play FIFO 1 024) still reach the radio | 1 024 VERIFIED; 65 536 value VERIFIED, unit INFERRED (`01-replay.md` §2.2); behaviour VERIFIED by B6 | |
| U12 | A play whose `at` the radio has not reached, STOPped after issue and before `at`, still streams a buffer's worth from `at` (variable tail) | VERIFIED (B7 10 MS/s; lease mode at 1, 10, 200 MS/s: probe2 item 9) | `bench/2026-12-08-8c-probe2/README.md:20` |
| U14 | Starvation: the UNDERFLOW arrives a constant number of ticks before the computed end of the last command (1 342 at 1 MS/s, 814 at 10 MS/s, 1 198 at 200 MS/s) | VERIFIED, 30 trials, X300 #1, one port, lease 1 s x 2; other rates INFERRED | `bench/2026-12-08-8c-probe2/results/item07b.jsonl` |
| U15 | A late timed packet is dropped (`time_past` is `>=`) and reported `ERR_TX_LATE_DATA`; B7 saw 20 TimeErrors per continuous trial and RF at once; the fake's single report at the issue tick and its exact emitted length are model choices | `>=` VERIFIED, rest model | `radio_tx_core.v:281-284,337-376`; `bench/2026-12-07-8c-probe/results/b7.jsonl:11` |
| U16 | A Replay play packet: 2 032 sc16 items in the probe2 runs | VERIFIED as recorded (that bench) | `bench/2026-12-08-8c-probe2/results/item09.jsonl:6` |
| U13 | `rfnoc_graph::make(args)` returns the graph a C API `uhd_usrp_make` of the same args opened | code VERIFIED, coexistence VERIFIED (B9) | `01-replay.md` §2.2 |

## 1. Plan-level choices

1. **C++ build: call `c++` from `build.rs`, no `cc` crate (recommended).** `cc` would add registry packages (`cc`, `shlex`, ...) and fail `po_04` and the GZ-5 text, so the stage would also have to edit the governance baseline for a convenience. `build.rs` already shells out to `pkg-config`; adding one compile and one archive is ~40 lines: `$CXX` else `c++`, `-std=c++17 -O2 -fPIC -Wall -Wextra -Werror`, UHD headers as `-isystem <includedir>` (from `UHD_INCLUDE_DIR`, else `pkg-config --variable=includedir uhd`, the pair of `UHD_LIB_DIR`), `ar rcs` into `OUT_DIR`, `rustc-link-lib=static=ezsdr_replay`, `dylib=stdc++`, `rerun-if-changed=cpp/`. Only under `CARGO_FEATURE_UHD`; messages name both ways, as UR-35 does. Cost: Linux/libstdc++ only (macOS would need `c++` to link `c++`); the project builds on Linux and in the image. Rejected: `cc` (lock, PO-4); a CMake build (a tool for 300 lines).
2. **Replay surface of `Device` (UR-2b): provided methods with refusing defaults, all per device, ports numbered as the block's.** `replay_open`, `replay_connect`, `replay_record`, `replay_send`, `replay_fullness`, `replay_record_restart`, `replay_play`, `replay_stop`, `replay_poll`. No `free` method: the handle is freed with the device (`Drop`, below), so "used after free" cannot be written. `replay_open` = the C `open` + `info` + a STOP on every port, in port order, before it returns (B1; no handle ever exists unstopped). Sketch (types in a new always-compiled `src/replay.rs`):
   `ReplayInfo { mem_bytes: u64, word_bytes: u32, ports: usize }`; `ReplayLink { port, slot, tx_channel }` (`slot` 0 = A, 1 = B, chosen by the Provider from the markup it sets; the fake checks it against its spec table — Q6); `ReplayPlay { port, offset_bytes, buffer_bytes, num_samps, at: Option<i64>, eob: bool }` (`eob: false` = `NUM_SAMPS_AND_MORE`; the Device refuses unaligned or zero buffers, `offset + buffer > mem`, and a `num_samps` that is not a whole number of words; the whole-period lease rule is the 8c-2b feeder's); `PlayOutcome { Queued, QueueFull }` (`QueueFull` = `op_failed`, an expected answer, not an error); `ReplayPoll { reports: Vec<TxReport>, full: bool }` (the existing `TxReport`, `channel` = the port); `pub const REPLAY_QUEUE: usize = 128`.
3. **Upload is primitives, not one blocking call (Q2, recommended).** The decided single C `upload` would hold the device lock for seconds (1 GiB at 380 MB/s is ~2.8 s) and, under UR-3's one-mutex rule, block the lease feeder's `replay_play` on a playing port past its ~1 s slack: a starvation the design does not list. So `replay_record(port, offset, bytes)` (config + `record_restart`), `replay_send(port, &[Iq], timeout) -> Result<usize, DeviceError>` (one chunk, ≤ 1 MiB, through the upload streamer; a short count is a short send, not an error, and the Provider decides), `replay_fullness(port)` and `replay_record_restart(port)` (the cleanup after a failed or cancelled upload) are short calls; the loop, the chunk size, the cancel check between chunks and the fullness timeout are the Provider's (8c-2b), written once, run on both devices. If the orchestrator keeps one `upload`, section 4.1's upload rows change to one blocking call with a `cancel: &AtomicBool`, and the lock rule moves into the C++ (INFERRED thread safety between `record` and `play` on different ports, unmeasured: B2's port-0 play was started before the port-1 upload).
4. **Replay model state lives with the fake, not in `device.rs`**: a new `src/fake_replay.rs` (`pub(crate)`, state, rules, `#[cfg(test)] mod tests`) and `FakeDevice`'s trait methods delegate in one line each. Config: `FakeConfig.replay: Option<FakeReplayConfig { mem_bytes, word_bytes, ports, link_bytes_per_s, packet_samples }>` (defaults = the X300 HG numbers of B1: 1 GiB, 8, 2; `packet_samples` default 2 032 (U16); `starve_early_ticks` per rate (U14); every test uses a zero region longer than a packet), plus `left_playing: Vec<(port, LeftPlaying::{Continuous, Chain})>`. Faults join the existing `FakeFault` list (UR-33's "scripted faults"): `ReplayUploadFails(chunk)`, `ReplayUploadShort(port)` (fullness reports fewer bytes than recorded, once), `ReplayOpFailed(nth_play)`, `ReplayDramUnderflow(port, Duration)`, `ReplayUploadLost(chunk)`; loss of the other calls is `LostOnCall("replay_play", n)` and the like (names added to the doc list) and `Lost(Duration)`. Starvation needs no fault: it is a chain nobody feeds.
5. **Everything on the manual clock.** Ops read `host.now()`; a send of a chunk calls `host.sleep(bytes ÷ link_bytes_per_s)`; the fake records each op's exact tick in `FakeDevice::replay_log()` (`cfg(test)`, `Vec<ReplayEvent>` with `start_tick`, `end_tick`, `port`, `offset`, `len`, `no_eob`), and the test's oracle is a number the test derives from the spec formula (never the log's own arithmetic) plus the clock having reached it. Nothing sleeps for a verdict; chunk sleeps run in a lib test on the test thread (non-participant, clock runs at real speed while all participants idle) only where an upload is the thing tested, and those cases are ≤ 20 simulated ms (1 MiB at 400 MB/s ≈ 2.6 ms; memory 4 MiB in tests).
6. **The #142 state is one value per radio channel** (`Radio { burst: Closed | Open | PolicyWait }`), set by "an end without EOB" (STOP of a no-EOB command, a natural end of a no-EOB chain, a DRAM underflow) and by a late first packet, and consumed by the next play's first packet: dropped, the rest streams at once and not at `at` (U7, U8). A play with EOB that is longer than `packet_samples` ends it `Closed` with an EOB ACK; one of at most one packet loses its EOB with the first packet (INFERRED, `01-replay.md` §4.6) and the test pins that the zero region exceeds the packet. A graph rebuild never happens in the fake (a stale state survives until a closing play), stricter than the device.
7. **Dropped while playing is a test failure** (Q5, recommended): `Drop for FakeDevice` panics, as it does for `aborted`, when a port is playing or its STOP is unconfirmed, unless the test took it with `take_replay_unconfirmed()`. Hardware does not abort here (the radio just keeps going for the lease), so this is stricter on purpose: F7 (never free while it may play) becomes red in 8c-2b's tests.
8. **Bundle.** `Bundle` implements the Replay methods: one leaf passes to it; more than one leaf refuses with a non-loss `DeviceError` ("UR-2b: Replay on a Bundle of more than one device is routed per device in a later step"); `_of(i)` routing (as `set_time_now_of`) is decided with the Provider's bundle path in 8c-2b (Q3).
9. **FFI contract (UR-3b).** `cpp/replay.h` declares, `cpp/replay.cpp` defines, `uhd.rs` re-declares by hand (the repository's own rule): `ezsdr_replay_{open,info,connect,record,send,fullness,restart,play,stop,poll,free}`, and three exported probes `ezsdr_replay_selftest_empty` (a handle with no graph), `ezsdr_replay_selftest_throw(kind)` (throws a `uhd::io_error`, a `uhd::op_failed`, a `std::runtime_error` or an `int`, by `kind`) and `ezsdr_replay_selftest_stats(*calls, *live)`. Every function: first statement is `EZSDR_GUARD(h, err, errlen, { ... })`, which expands to `try { ... return OK; } catch (const uhd::op_failed&) ... catch (const uhd::exception& e) { code = e.code() } catch (const std::exception&) { 70 } catch (...) { 100 }`, writes the text into the caller's buffer, truncated with a NUL, never throws, and counts the call. A function on a handle with no graph throws `uhd::runtime_error("replay handle is not open")` inside the guard (a legitimate misuse check, and what the empty-handle test reaches). Return codes are UHD's own numbers plus `EZSDR_REPLAY_QUEUE_FULL = 1000` (only `play` returns it); the Rust side classifies them in the one `check_with` (a `streaming` call: IO/USB/OS are loss, RUNTIME/EXCEPT are not), so UR-29's "no other code classifies" stays true. **Lock contract (UR-3b).** The handle is an `Arc<ReplayHandle>` in `replay: Mutex<Option<Arc<ReplayHandle>>>` (cloned out, slot lock dropped, before any native call). `replay_open`, `replay_connect` and `Drop` mutate the graph and take `UhdDevice::control` (UR-3's order: `control` first), then the replay control mutex. `replay_record`, `replay_fullness`, `replay_record_restart`, `replay_play`, `replay_stop` take the replay control mutex only, held for the one native call. `replay_send(port, ..)` takes only that port's upload mutex (like `TxStream`), never `control` or the replay control mutex, and its native call waits at most `timeout`. `replay_poll` is non-blocking (timeout 0) and takes no lock beyond the slot's brief read. No call holds two locks except `control` then replay control. Every call checks `lost` UNDER its own lock before the native call and marks loss through the one classifier (mech `loss-checked-apart-from-call`). Ownership: `ReplayHandle(*mut c_void)`, no `Clone`, `Drop` calls `ezsdr_replay_free` once unless the device is lost (then it is leaked, UR-29's reason: `rfnoc_graph` teardown writes the device). `UhdDevice::drop` frees the handle BEFORE `uhd_usrp_free` (design S12; B9 shows either order passes, so this is a rule of ours, not of UHD); a lost device moves it into `Kept` (a new field), and `reclaim` frees it before the usrp. No callback into Rust and no C++ thread exist.

## 2. What runs where

| Check | Where | Gate step |
|---|---|---|
| Fake model, pure rules, trait defaults, Bundle | default build, lib unit tests and `tests/fake.rs` rehearsals | `test`, `clippy` |
| C++ compiles (`-Werror`), links, runs: exception codes, guards, free/live counters, header/declaration match | feature `uhd`, lib unit tests in `uhd.rs` and `tests/uhd_api.rs`, no device | `uhd-clippy` (builds the C++ through `build.rs`, so a C++ error fails it), `uhd-test` (runs the native tests) |
| Hardware smoke tests compile | feature `uhd`, `tests/hardware.rs` | `hw-build` (`--no-run`) |
| Hardware smoke tests run | owner's bench session (8c-3); none transmits | not in the gate |
| Mutation rows | rows with `features: ["uhd"]` run in the `ezsdr-v4-dev:uhd4.10` image (libuhd, g++); the rest default | `remote_mutate.py` only |

## 3. FakeDevice's model, rule by rule (each rule is a test below; mark = how sure the copy is)

| Rule | Model | Mark |
|---|---|---|
| R1 memory | one sparse backing store per device (DRAM is shared), record state per port; a record needs a word-aligned offset and a non-zero word-multiple size inside `mem`; a play over bytes not fully written is flagged `garbage` (the Module writes zeros at every open, decision of 12-08) | UHD alignment VERIFIED (`replay_block_control.cpp:680-709,772-775`); garbage rule INFERRED, stricter on purpose |
| R2 upload | `record` sets the target; each `send` takes ceil(bytes×1e9/link_bytes_per_s) ns on the host clock and lands at its end; `fullness` = bytes landed; a second `record` on the port restarts it | the 380 MB/s link figure is the owner's declared `U` (B2/items 3-4); the fake's value is the test's, not a claim |
| R3 play queue | 32 pending entries per port; the active command is not counted and a dequeue frees a slot; `QueueFull` when the 32 pending are full; STOP passes and purges that port's pending commands only | U3, U4, U5 VERIFIED |
| R4 chain | first command timed at `at` (device tick), later untimed ones start at the previous end exactly; length in ticks = samples × ticks-per-sample of the linked channel's applied rate | U1, U2 VERIFIED; abutting B3/B4 (no underflow in 30/300 s) |
| R5 natural end | a no-EOB chain that runs dry (starvation) gives UNDERFLOW at last end minus `starve_early_ticks(rate)`, no EOB, state `PolicyWait`, and the log records `queued_after = 0`; an EOB command's end gives an EOB ACK at end+1 tick (as the existing BurstAck) | U14 VERIFIED (conditions above); U5, U7 VERIFIED; the +1 tick copies the existing fake |
| R6 STOP | clears the queue; the radio still emits `min(remaining of what the block had read, 66 560)` samples, then an UNDERFLOW at that tick (no-EOB) or an EOB ACK (continuous or EOB command); port not playing from `s` | U5, U11 VERIFIED (B6: 66.4 ms at 1 MS/s; 0.455 ms at 200 MS/s) |
| R7 shared report queue | one queue of 128 for all ports, oldest dropped; `poll` drains up to 128; `full = len ≥ 128` | U6 VERIFIED |
| R8 late timed play | `at <= now` is late (`>=`); first packet dropped with a TimeError at the issue tick, rest at once | U7 VERIFIED, U15 |
| R9 #142 | `PolicyWait` after a STOP, a natural end or a DRAM underflow of a no-EOB command; the next play's first packet is dropped and the rest streams at once; a play over `packet_samples` with EOB ends `Closed` with an ACK | U8 behaviour VERIFIED, mechanism INFERRED |
| R10 STOP in [issue, at) | a lease-mode (no-EOB) command: 66 560 samples stream from `at`, then UNDERFLOW and `PolicyWait`; an EOB command: its EOB ACK instead and `Closed` | U12 VERIFIED (variable tail: the 66 560 is a model choice) |
| R11 DRAM underflow fault | the current command is cut at the fault tick, UNDERFLOW at that tick with a successor queued (`queued_after >= 1`), state `PolicyWait`; later commands continue (INFERRED; no test depends on it) | INFERRED |
| R12 left playing | at creation, a port is `Continuous` (STOP gives an EOB ACK) or `Chain` (STOP gives UNDERFLOW and `PolicyWait`) until `replay_open` STOPs it | INFERRED (what a killed process leaves; bench 12-08 step 4 saw `moving=0` only after reopening) |
| R13 loss | after a loss every Replay call returns the recorded `lost` error and appends no event | existing `lost_at` pattern |

## 4. Tests

Names are `rp2_*`; all are lib unit tests in `src/fake_replay.rs` (`mod tests`) unless a file is named; `advance` = `device.host().advance_for_test`. The X300 numbers in expectations come from `ezsdr_radio::replay` (`plan_dram`, `tile_samples`, `sub_period_parts`, `stop_window_ticks`) wherever 8c-1 has the rule.

### 4.1 Upload, queue and chain (sub-step 2a-1)

| Test | Asserts / how observed | Fails under |
|---|---|---|
| `rp2_01_open_stops_every_port_after_discovery` | `replay_open` on a 2-port fake: the call log is `stop 0, stop 1` (port order) before the call returns and before any connect or other use; returns `ReplayInfo` equal to the config. `ports: 1` logs one stop | a STOP skipped for an idle port, order reversed, STOP after a connect |
| `rp2_02_info_gives_the_block_registers` | `mem_bytes`, `word_bytes`, `ports` come from the config; `plan_dram(info…)` with tx 1 and 2 gives the 8c-1 numbers (268 427 264 / 134 213 632 samples) and tx 3 is `PortsExceeded` — the boundary on both sides | a fake returning constants; a rule edit that moves the share |
| `rp2_03_a_send_takes_its_bytes_over_the_link` | on a participant (`drive`), `record(port 0, 0, 3 MiB)` then three sends: each `send` ends with the clock exactly at start + d, d from the formula for a chunk whose duration in ticks is fractional (floor != ceil); the `Fake` state lock is not held across the sleep (a second thread's `replay_poll` returns during it); `fullness` = 1, 2, 3 MiB after each | send instant; floor vs ceil; bytes ignored; lock held across the sleep |
| `rp2_04_fullness_short_and_failed_uploads` | `ReplayUploadShort`: `fullness` stays below the recorded bytes once; `ReplayUploadFails(1)`: the second `send` is an error (not lost), the first chunk's bytes stay landed, `record_restart` zeroes `fullness` and a new `record` starts clean | a fault that does nothing; a restart that keeps the count |
| `rp2_05_a_play_over_unwritten_bytes_is_garbage` | play over a region where one chunk is missing: log `garbage: true`; fully written: false | R1 removed |
| `rp2_05b_dram_is_shared` | the zero region uploaded through port 0 is played by port 1 with no second upload (`garbage: false`); port 1 records at an address port 0 plays: the played content changes (the overwrite is visible); adjacent aligned regions with distinct contents each play their own; a record into the reserved zero region is refused by the Device (the input of the 8c-2b boundary guard) | per-port stores; overwrite invisible; overlap accepted |
| `rp2_17_alignment_and_bounds` | each of: offset not a word multiple, zero buffer, buffer not a word multiple, `offset + buffer > mem` (and an overflowing sum), `num_samps` = 3 sc16 samples (12 bytes, word 8): non-lost refusal; the aligned neighbours accepted | unchecked or wrapping arithmetic; truncation to 2 words' worth |
| `rp2_18_a_record_is_one_call` | `replay_record` logs one `record` and one restart, with no waiting loop (clock unchanged) | a v3-style 250 ms flush loop |
| `rp2_06_the_queue_has_32_pending` | one future-timed play, advance until it is dequeued (still waiting for `at`), then 32 more are `Queued` and the 33rd `QueueFull` (the active command does not count); a dequeue frees a slot; `replay_stop` on port 0 while full is accepted, purges only port 0's pending (port 1's remain), and the next play on port 0 is `Queued` | the active command counted (refuses the 32nd); 33 accepted; STOP refused when full; STOP purging port 1; space not reset |
| `rp2_07_op_failed_fault` | `ReplayOpFailed(0)`: the first play is `QueueFull` though the FIFO is empty, the second `Queued`, nothing was queued by the first | fault ignored; fault consuming a slot |
| `rp2_08_n1_a_chain_abuts` (N1, device half) | buffer of L = 1 000 samples (distinct values), each command `buffer_bytes` = L, `num_samps` = 1 000 000 (1 s), two queued before the first finishes: first timed at `at`, second untimed; a test-local top-up (one command per 1 s; advance steps that CROSS a command boundary between observations) for 30 s. Log: every `start_k+1 == end_k` exactly, every `num_samps` a multiple of L, the played samples across the wrap and the seam equal the buffer's cyclic continuation, no report in `poll`, `at` honoured to the tick | a gap or overlap at the seam (`max(now, end)`: crossing the boundary makes it differ); buffer played once (1 ms); phase restart at a seam |
| `rp2_08b_sub_period_parts` | two queued commands with different `(offset, buffer_bytes)` (parts of one period from `sub_period_parts`): the played samples are part 1 then part 2, no seam, each from its own region | one buffer per port instead of per command |
| `rp2_09_n1_a_late_refill_starves` (S10b building block) | same chain, top-up stopped: `poll` gives exactly one UNDERFLOW at last end (`at` + 2 s) minus 1 342 ticks (1 MS/s; 814 at 10, 1 198 at 200 MS/s, from the records), no EOB ACK, log `queued_after == 0`, state `PolicyWait` | UNDERFLOW at poll time or exactly at the end (the 30 trials refute it); ACK instead; offset not per rate |
| `rp2_10_a_chain_at_two_rates` | 1 MS/s and 200 MS/s: end ticks follow the channel's applied rate (the rate read at play time from the linked channel) | rate fixed at connect or 1 MS/s hard-coded |
| `rp2_11_connect_checks_the_link` | `replay_connect` with a `slot` that is not the channel's slot in the fake's spec table, a port ≥ ports, or a channel not in the table: non-lost error; a correct link Ok and the log names destination block and port (slot 0 -> Radio#0:0, slot 1 -> Radio#1:0; `x3xx_radio_base.yml:62-84`) for an A+B layout, a reordered markup (`B:0 A:0`) and a B-only layout; a play on an unlinked port: error | unchecked mapping; slot swap |
| `rp2_12_f4_the_shared_queue_drops_its_oldest` | six cycles of (EOB command played to its end, giving an ACK) on port 1 plus port 0 events interleaved until 130 reports are produced with no poll: `poll` returns exactly 128 reports, the 2 oldest are gone (the first returned report's tick is the third produced), `full == true`; the next `poll` returns none and `full == false`; 127 reports leave `full == false`; exactly 128 sets it | capacity 129; newest dropped; per-port queues (a port-0 flood must lose a port-1 STOP confirmation: assert the dropped two include a port-1 report); `>` instead of `≥` |
| `rp2_13_poll_rule_is_one_function` (in `src/replay.rs`) | `ReplayPoll::from_drained(vec)` sets `full` at `len ≥ REPLAY_QUEUE`; the Fake calls it, `UhdDevice::replay_poll` calls it (the C++ only drains up to 128) | the rule written in both places (mech `radio-rule-implemented-twice`): the UHD test `rp2_u09` asserts the C++ never decides it |
| `rp2_14_a_valid_stretch_ends_at_the_last_clean_poll` (F4, closed in 2a-1) | `ReplayWatch::observe(tick, &poll)` (`src/replay.rs`): clean polls at t = 10, 20, a full poll at 30 → valid until 20; a later clean poll at 40: still 20 (frozen) | validity advanced by a full poll; reset by a later clean one; endpoint 30 or 40 |
| `rp2_15_loss_in_each_call` | `LostOnCall("replay_play", 0)`, `("replay_send", 1)`, `ReplayUploadLost(1)` (partial memory), `Lost(Duration)` during a chain: the failing call is `lost: true`; every later Replay call returns lost; the call log gets no new Replay event after the loss; `marked_lost` set | a call succeeding after loss; loss on one call only |
| `rp2_16_defaults_and_bundle` | `Minimal`: every Replay method answers a non-lost refusal naming UR-2b; `Bundle` of one passes through (recording leaf sees the same arguments); a `lost: true` answer from a one-leaf Bundle's Replay call stamps `device: Some(0)`, latches admission, and later Replay calls (all nine) make no leaf call (extending `bundle_of_one_stamps_device_0_on_every_error` and `bundle_a_closed_bundle_makes_no_leaf_call_in_any_method_that_reaches_one`); `Bundle` of two refuses non-lost for each method | a default that panics or is `lost`; Bundle sending to leaf 0 of two; no stamp or latch |

### 4.2 STOP, #142, lateness (sub-step 2a-2)

| Test | Asserts / how observed | Fails under |
|---|---|---|
| `rp2_20_n3_stop_unconfirmed_until_underflow` (S8's device half) | chain playing at 1 MS/s; STOP at device tick s: `poll` right after gives nothing; one tick before s + 66 560 samples nothing; at it one raw record `{Underflow, port, tick ≥ s}`, no ACK; port not playing; queue empty. Also: a closing EOB play whose ACK is withheld (`DropBurstAck`) leaves no ACK in `poll` (missing-ACK case); the ACK of a still-playing zero play is absent until its end + 1 tick (pending-ACK case) | UNDERFLOW at s; ACK; delay 0; queue kept; ACK early |
| `rp2_19_reports_keep_port_and_order` | stale port-0 UNDERFLOW left unread, STOP port 0, then a fresh port-1 UNDERFLOW before port 0 drains: `poll` returns the records in generation order with their own ports and ticks; an untimed report has `tick: None` | port identity dropped; tick invented; wrong report matched |
| `rp2_21_stop_delay_follows_the_rate` | rates 1, 10, 200 MS/s: UNDERFLOW tick − s = 66 560 samples at each; each inside `stop_window_ticks` (the 8c-1 W = T + N/rate with N = 74 752); the 200 MS/s delay is 0.333 ms | constant ms delay; delay beyond W |
| `rp2_22_a_stop_near_the_end_gives_what_is_left` | STOP when only 1 000 samples of the command remain: UNDERFLOW at the command's end, not 66 560 later | fixed 66 560 regardless |
| `rp2_23_n3_142_without_the_zero_play_streams_at_once` | chain, STOP, UNDERFLOW seen; no zero play; `play` timed at `at` = now + 50 ms: the log's start tick is the issue tick (not `at`) and the first packet is dropped (log `dropped_first: true`, no TimeError). The same with the zero play first starts at `at` exactly. This is the sentence of §10.2 N3 ("without the zero play the FakeDevice streams at once and the test fails") | stale state not modelled; cleared by the STOP; cleared by any play |
| `rp2_24b_stale_state_is_per_port` | two ports; a STOP leaves both stale; the zero EOB play on port 0 closes only port 0: port 1's next timed play still streams at once | one stale flag for the device |
| `rp2_24_the_zero_play_closes_the_burst` | zero region from `plan_dram` (8192 samples, longer than `packet_samples`), untimed, `eob: true`: one EOB ACK at its end + 1 tick; state `Closed`; the next timed play starts at `at` to the tick. Zero region of ≤ `packet_samples`: no ACK, state still `Closed` but the EOB was dropped (pins the INFERRED rule so a shorter region fails) | zero play that does not clear; ACK missing; region shorter than a packet accepted unnoticed |
| `rp2_25_every_end_without_eob_leaves_the_state` | three ends — STOP, natural end (`rp2_09`), DRAM underflow (`ReplayDramUnderflow`) — each followed by a timed play without a zero play streams at once; each followed by the zero play starts on time (the orchestrator's decision of 2026-12-08, question 4: the zero play follows every end without EOB) | a state set by STOP only |
| `rp2_26_dram_underflow_fault` | `ReplayDramUnderflow(0, 400 ms)` in a 1 s no-EOB command with a successor queued: UNDERFLOW at 400 ms, log `queued_after >= 1`, segment length 400 000 samples, state `PolicyWait` | command not cut; `queued_after` 0 |
| `rp2_26b_dram_underflow_inside_the_starvation_window` | the same fault placed within `starve_early_ticks` of a command's end with a successor queued: `queued_after >= 1`; a starvation at that same tick has `queued_after == 0`: the two are told apart by the queue, not by the tick (8c-2b's classifier input) | a model that tells them apart by tick |
| `rp2_27_late_play` (B7) | timed play with `at` 50 ms in the past: one TimeError at the issue instant, first packet dropped (2 032 samples), the rest streams from the issue instant to the command's end; an EOB command's ACK follows. `at == now` is late too (`>=`); `at == now + 1 tick` is on time | whole command dropped; no TimeError; strict comparison |
| `rp2_28_stop_between_issue_and_at` (B7, F5's device half) | no-EOB play issued with `at` = now + 200 ms; STOP at now + 10 ms: 66 560 samples stream from `at`, UNDERFLOW at `at` + 66 560 samples and state `PolicyWait` (a following timed play without a zero play streams at once); an EOB play gives its ACK and `Closed` instead; at 1 and 200 MS/s. A STOP after `at` plus half the buffer streams the rest only | STOP cancelling an issued command (the Provider must hold the command; this test must fail a model that cancels it); ending at STOP + N |
| `rp2_29_left_playing_is_stopped_by_open` | `left_playing = [(0, Continuous), (1, Chain)]`: before `replay_open` the log shows both streaming; after it, each stopped at its STOP tick; port 0 gives an EOB ACK, port 1 an UNDERFLOW; port 1 is in `PolicyWait` (and the open does NOT clear it — the Provider's closing zero play does; pinned so 8c-2b has to do it). Not calling `replay_open` leaves them playing | open that skips a port; a graph-rebuild shortcut that clears the state |
| `rp2_30_drop_while_playing_fails` | an ordinary fake dropped with a playing port panics in `Drop` with the UR-33 text; after `replay_stop` and the UNDERFLOW read it drops quietly; a test taking the flag with `take_replay_unconfirmed()` does not panic; a fake `marked_lost` or lost by fault, dropped while playing, drops quietly (S11/F1) | no check; idle ports checked; STOP issued but unconfirmed not counted; the loss path panicking |

### 4.3 FFI ownership and the native layer (sub-step 2a-3; feature `uhd`, no device)

All in `uhd.rs` `mod ffi_tests` or `tests/uhd_api.rs`, serialised on `TEST_LOCK` (the stats counters are process-global). The C++ gives the tests a **recording substitute handle**: `ezsdr_replay_selftest_handle(&h)` returns a handle whose backend logs every native call (function, port, arguments) and can be told to fail call `n` with a UHD code, to wait on a gate in `send`, and to hand back a canned report list; the production functions run their real guards and marshalling on it. `UhdDevice` gets a `pub(crate) replay_open_from(acquire)` seam, so the open sequence after acquisition (info, STOP on each port, cleanup) is the real code. `ezsdr_replay_selftest_empty` (no graph) stays for the misuse path; `selftest_throw(kind)` exercises the guard's arms.

| Test | Asserts / how observed | Fails under |
|---|---|---|
| `rp2_u01_every_function_answers_a_code_and_a_message_on_an_empty_handle` | each of the 11 functions on an empty handle gives code 43 (`value_error`) and a text with "not open"; no unwinding | a function without the guard; null deref |
| `rp2_u02_every_exception_kind_is_caught_and_coded` | `selftest_throw`: `uhd::io_error` -> `error_from_uhd_exception`'s 30; `uhd::op_failed` through a non-`play` function -> 47; `uhd::value_error` 43; `std::runtime_error` 70; an `int` 100 ("Unrecognized exception"); the boost arm 60 if present | an arm missing or reordered; `error_from_uhd_exception` bypassed |
| `rp2_u03_the_guard_is_in_every_function` | source scan: every `EZSDR_REPLAY_API` definition's first statement is `EZSDR_GUARD`; counts of definitions equal the header's and `uhd.rs`'s | an unguarded function |
| `rp2_u04_a_message_longer_than_the_buffer_is_truncated_with_a_nul` | a Rust array `[0xAA; 16]`, `errlen` 8: bytes 8.. stay 0xAA, byte 7 is NUL; `errlen` 1 -> NUL only; 0 -> untouched | off-by-one (fails by assertion, no stack smash) |
| `rp2_u05_the_header_and_the_declarations_agree` | the Rust block's names and types equal `cpp/replay.h` (text comparison) and its literal mutation case | `u32` for `size_t` |
| `rp2_u06_free_is_once_and_zeroes_the_handle` | `ezsdr_replay_free(&mut h)` frees and zeroes `h`; a second call and a null are no-ops (stats `live` 0, one free); a source scan finds no `Clone` derive or impl for `ReplayHandle` | double free; leak; a Clone |
| `rp2_u07_a_lost_device_leaks_the_handle` | marked lost, the `UhdDevice` dropped: `live` stays 1 and the handle sits in `KEPT`; an UNmarked device whose `answers` (the newly shimmed `uhd_usrp_get_time_now`) fails in `Drop` is kept the same; `reclaim` of an answering device frees the handle once, before `uhd_usrp_free` (the replaced free records the order) | free after loss; reclaim order |
| `rp2_u08_the_handle_is_freed_before_the_device` | the replaced `uhd_usrp_free` asserts `live == 0` when it runs | order swapped |
| `rp2_u09_a_call_after_a_loss_never_reaches_the_native_layer` | after a loss every `replay_*` returns the lost error and the backend's call log is unchanged | check outside the lock |
| `rp2_u10_poll_drain_cap` | the substitute holds 200 reports: one `replay_poll` returns 128 with `full`; the next returns the rest with `full == false`; `full` comes from `ReplayPoll::from_drained` | cap missing; C++ or `uhd.rs` deciding `full` |
| `rp2_u11_error_mapping_through_the_wrappers` | through real `UhdDevice` methods: FIFO-full (space register 0) via `play` -> `QueueFull`; an `op_failed` that is not FIFO-full via `play` -> an error (47, not lost, not `QueueFull`); IO/USB/OS on any call -> lost and the device flag set; RUNTIME on `play`/`stop`/`poll`/`send`/`record`/`fullness`/`restart` -> lost, on `open`/`info`/`connect` -> not lost; EXCEPT on `open` -> a refusal | every `op_failed` mapped to FIFO-full; wrong `streaming` flag; classifier bypassed |
| `rp2_u12_arguments_reach_the_native_layer` | recording backend: `replay_play` logs `config_play(offset, buffer, port)` then the command (mode MORE/DONE, `num_samps`, timed/untimed, tick); `replay_record` logs one `record(offset, size, port)` and no flush loop; `replay_open` logs `open, info, stop 0, stop 1` and nothing before the stops | a swapped argument; a lease played as one buffer; the open STOP skipped for port 1 |
| `rp2_u13_poll_fidelity` | canned `{code, port, has_tick, tick}` come back as `TxReport` with the same code, `channel`, `Some/None` tick and order (stale port 0, then fresh port 1) | port or tick invented |
| `rp2_u14_native_bounds` | C++ refuses unaligned offset/size, zero size, `offset + size > mem` (incl. overflow) and an odd-word `num_samps` byte count with `value_error` | checks only in the fake |
| `rp2_u15_a_blocked_send_does_not_block_the_others` | the substitute's gate holds `send` on port 1 in thread A; thread B's `replay_play`, `replay_stop`, `replay_poll` and `time_now` all return before the gate opens (barrier, as `pair()` in `ffi_tests`) | one mutex across the send; `control` held across `send` |
| `rp2_u16_graph_mutation_serialises_with_control` | `replay_connect` and `time_now`/`set_time_now` never run concurrently (the `PROBE` rendezvous of `uhd_pps_calls_hold_the_control_mutex_through_the_error_read`) | connect outside `control` |
| `rp2_u17_a_send_times_out_and_short_sends` | the substitute returns 3 of 8 samples, then a timeout: `replay_send` returns `Ok(3)` for the short count and an error for the timeout (substitute-driven, no sleep) | short send as error; no timeout |
| `rp2_u18_open_failures_after_acquisition` | the substitute fails `info`, then `stop 1` with a live refusal (47): `replay_open` returns the refusal, no usable handle is retained, the handle is freed once, the slot is `None`; the same with a lost code (30): the flag is set BEFORE unwinding and the handle is kept, not freed | a half-made handle kept or freed after loss |
| `rp2_u19_the_admission_race` | thread A holds the gate in `send` on port 1; thread B queues `replay_play` behind a gated `record` on the replay control mutex; loss is published (`mark_lost`); the gate opens: B returns the lost error and the backend never logs B's call | check before the lock, not under it |

Not testable without hardware: that the real functions do what UHD does (`rfnoc_graph`, `connect_through_blocks`, `record`, `play` shapes), `rfnoc_graph` thread safety across control, the upload streamer and the other port (8c-3), and the unit of ep0's buffer. `tx_open` on a Replay-connected channel is not modelled by the fake (it has no graph); a Replay radio never opens that streamer, which is 8c-2b's arm test.

### 4.4 Hardware smoke set (`tests/hardware.rs`, feature `uhd`, `#[ignore = "needs a USRP: see plan/phase7/bench.md"]`) and its rehearsals

None transmits (no play, no record to a connected radio's output): no attenuator question arises in 8c-2a. Each hardware test and its rehearsal call one shared function in `tests/common/replay_smoke.rs`, parameterised by the device, so a change of a rule turns the rehearsal red (AGENTS §9). The rehearsal runs on a `FakeDevice` with `FakeConfig::replay = X300_HG`, in `tests/fake.rs`, on the manual clock with no waits (every check is a non-blocking read).

| Hardware test | Expectation (its rule) | Rehearsal (default suite) booking the same boundary |
|---|---|---|
| `hw_8c_replay_open_info` | `info.mem_bytes % word_bytes == 0`; `plan_dram(info, tx 1)` and `(tx 2)` accept and give the 8c-1 numbers when `info` is the X300's (1 GiB, 8 B, 2 ports; B1, VERIFIED on both boards, HG only; XG INFERRED); `plan_dram(info, tx = ports + 1)` refuses | `replay_smoke_info`: same function on the fake; plus fakes with `ports: 1`, `mem_bytes − word_bytes`, `mem_bytes` not a word multiple, each moving the verdict as the rule says |
| `hw_8c_replay_open_stop` | after `replay_open`, polls for 100 ms of real time return no report on idle ports; a further `replay_stop(p)` is Ok and still silent; `replay_stop(ports)` is a non-lost refusal | `replay_smoke_open_stop` on the fake: log is `stop p` for every port before return, silence, out-of-range refusal; a variant with `left_playing` booked in `rp2_29` |
| `hw_8c_replay_connect` | `replay_connect` of port 0 to the first TX channel's slot Ok, no radiation (nothing played); a bad slot or port out of range: non-lost refusals; then the C API calls a Replay radio shares the graph with still work and the device is not lost: `rx_open(0,[0])`/`rx_close(0)`, `apply(Dir::Tx, 0, rate)` (the DUC rate, B9), `time_now` (no `tx_open` on the connected channel: it throws on 4.10, `multi_usrp_rfnoc.cpp:2735-2754`) | `replay_smoke_connect`: same calls on the fake; bad slot and bad port refuse (`rp2_11`); the shared-graph calls succeed on the fake (no rule-derived value: **cannot rehearse** beyond that) |
| `hw_8c_replay_free` | `open` → `replay_open` → drop → `uhd_replay_live_handles() == 0` (native-only witness) → `open` again succeeds and `info` equals the first; no abort | `replay_smoke_free`: drop of a quiet fake is silent; the same reopen-and-`info`-equal comparison on a second fake from the same config; drop with a playing port panics (`rp2_30`); the live count is native-only |
| `hw_8c_replay_info_matches_the_vocabulary` | `plan_dram` on the device's `info` gives the numbers of `ezsdr_radio`'s Replay `Description` for 1 and 2 channels (no `ezsdr-mock-radio` dependency, `ma_03`; Mock parity is 8c-2c's, in `ezsdr-acceptance`) | the same comparison with the fake's `info` |

Audit of expectations that come from rules (AGENTS §9): the table above is the audit; every row either has its rehearsal or states why none exists. Existing hardware tests are untouched by 2a (nothing in `hardware.rs` calls a Replay method; the 30 `Device` implementors need no change).

## 5. Spec texts the stage makes true or false, and their `*Test:*` lines

Format: spec 22 DA-1 (normative text, one topic, `*Test:*` line, no rationale); new rules take the next free letter (`UR-2b`, `UR-3b`, `UR-33b`); `rules.py --base ad4dc1b6` must pass.

| Text | Change | Test line names |
|---|---|---|
| UR-2 (`:72`) "whose methods are exactly" | False once the methods exist: the list gains a pointer to UR-2b; UR-2b lists the nine Replay methods, their types, the open STOP, the refusing defaults, the Bundle rule | `rp2_16`, `rp2_01`, `rp2_02`, `rp2_11` |
| UR-3 (`:127`) "implements Device on UHD's C API, and is the crate's only unsafe code; declares by hand exactly the functions it calls, all present in UHD 4.10.0's headers" | False for `ezsdr_replay_*` (ours, not in UHD's headers): the sentence is narrowed to the UHD functions; UR-3b states the C++ layer: location `cpp/`, the eleven functions and three probes, the guard, the codes, the text buffer, the handle (heap, Rust-owned, freed once before `uhd_usrp_free`, leaked after a loss), no callback and no C++ thread, one mutex and the loss check under it | `rp2_u01`-`rp2_u19` (full function names in the spec text, as `rules.py` requires) |
| UR-3's threads paragraph | gains the lock contract of 1.9 (graph-mutating calls under `control`; short calls under the replay control mutex; `replay_send` under its port's upload mutex with a timeout; `replay_poll` lock-free) | `rp2_u15`, `rp2_u16`, `rp2_u17`, `rp2_u19`; the chunk size is the Provider's (8c-2b): **none named** |
| UR-33 (`:512`) "faithful to the device in the ways the tests depend on" | True and incomplete: UR-33b names the Replay model (R1-R13) and the stricter-than-device choices (stale state not cleared by a rebuild, drop-while-playing panics, 32-entry FIFO INFERRED) | `rp2_03`-`rp2_30` |
| UR-35 (`:621`) "build.rs does nothing unless `CARGO_FEATURE_UHD`; then it links `uhd`…" | False: with the feature it also compiles `cpp/replay.cpp` with `c++` (flags, include dir from `UHD_INCLUDE_DIR` else `pkg-config --variable=includedir uhd`, `ar`, `stdc++`) and fails with a message naming both ways; no rpath; no external package | **none named** for the compile and link themselves (as for the existing line: the gate's `uhd-clippy` and `uhd-test` build it); `po_04` stays green |
| UR-34 (`:556`) "runs the bench's steps: hw_b1 …" | Becomes incomplete with five new names (Q8) | `hw_8c_*` named; the five rehearsals |
| §1 crate row (`:8`) "Feature `uhd` … compiles `src/uhd.rs` and links libuhd (UR-35)" | adds `cpp/` | — |
| U1 decision row (`design/18-uhd-radio.md:628`) | unchanged; the Ceiling's "a C++ shim implements the same trait" is now used: one line. Spec §1 scope (`:6`) acknowledges the Replay device layer. `plan/phase7/00-overview.md` GZ-5 is a historical record and is not edited (AGENTS §2); `po_04_the_lock_gains_no_external_package` stays green | — |

## 6. Mutation rows (ids `RP2A-nn`; Rust token anchors, exact substrings for C++; run only through `remote_mutate.py`; rows needing libuhd say `features: ["uhd"]`)

Rust, `src/fake_replay.rs`, crate `ezsdr-radio-uhd`, test_bin `lib`, filter `rp2_`:

| Id | Behaviour mutated | Killer |
|---|---|---|
| 01 | the first command starts at issue time, not `at` | `rp2_08`, `rp2_23` |
| 02 | a later untimed command starts at `max(now, end)` instead of the previous end (a gap) | `rp2_08` |
| 03 | FIFO space 32 → 33 | `rp2_06` |
| 04 | STOP refused when the queue is full | `rp2_06` |
| 05 | STOP does not clear the queue / reset the space | `rp2_06`, `rp2_20` |
| 06 | downstream samples 66 560 → 0 | `rp2_20`, `rp2_21` |
| 07 | STOP reports an EOB ACK for a no-EOB command | `rp2_20` |
| 08 | the delay is a fixed time, not samples ÷ rate | `rp2_21` |
| 09 | `remaining.min(N)` → `N` | `rp2_22` |
| 10 | the stale state is not set by a STOP | `rp2_23`, `rp2_25` |
| 11 | not set by a natural end / not set by a DRAM underflow (two rows) | `rp2_25` |
| 12 | the zero play does not close (state kept) | `rp2_24` |
| 13 | the packet-length rule (`len > packet_samples`) → `>=`, and → removed | `rp2_24` |
| 14 | a late first packet is not dropped | `rp2_27` |
| 15 | `time_past` strict → `<=` | `rp2_27` |
| 16 | a STOP before `at` cancels the command | `rp2_28` |
| 17 | the STOP-before-`at` buffer 66 560 → N/2 | `rp2_28` |
| 18 | report queue 128 → 129 | `rp2_12` |
| 19 | `push_with_pop_on_full` drops the newest | `rp2_12` |
| 20 | one queue per port | `rp2_12` |
| 21 | `ReplayOpFailed` ignored / consumes a slot (two rows) | `rp2_07` |
| 22 | send time floor instead of ceil / bytes ignored (two rows) | `rp2_03` |
| 23 | a play over unwritten bytes not flagged | `rp2_05` |
| 24 | `replay_open` skips the last port / stops after reading info (two rows) | `rp2_01` |
| 25 | `left_playing` stopped by nothing | `rp2_29` |
| 26 | a call after the loss succeeds | `rp2_15` |
| 27 | the drop-while-playing check removed / counts only confirmed stops | `rp2_30` |
| 28 | a chain's rate read at connect instead of at play | `rp2_10` |
| 29 | `connect` accepts a wrong slot | `rp2_11` |
| 30 | `ReplayDramUnderflow` cuts at the command end | `rp2_26` |

Rust elsewhere: `src/replay.rs` `full: len >= REPLAY_QUEUE` → `>` (`rp2_12`, `rp2_13`); `ReplayWatch` advances on a full poll (`rp2_14`); `src/bundle.rs` the multi-leaf refusal → pass to leaf 0 (`rp2_16`); `src/device.rs` a Replay default that returns `Ok` (`rp2_16`).

C++ and `uhd.rs`, `features: ["uhd"]`, test_bin `lib` or `uhd_api` (every row dies by an assertion, never by a signal or a compile error: `mutate.py` counts both as `ERROR`):

| Id | Behaviour mutated | Killer |
|---|---|---|
| U1 | the guard's last arm returns 0 instead of 100 for an unknown exception (a return-value flip, not a removed `catch`) | `rp2_u02` |
| U1b | the `uhd::exception` arm returns a constant instead of `error_from_uhd_exception(&e)` | `rp2_u02` |
| U2 | the `op_failed` arm moved after the `uhd::exception` arm | `rp2_u02`, `rp2_u11` |
| U3 | every `op_failed` mapped to QUEUE_FULL (the FIFO-space distinction dropped) | `rp2_u11` |
| U4 | text copy length `errlen` -> `errlen + 1` (the canary is in the same array) | `rp2_u04` |
| U5 | `free` does not zero `*h` / forgets `delete` (two rows) | `rp2_u06` |
| U6 | the call counter is not incremented on success (positive control through the substitute log) | `rp2_u12`, `rp2_u09` |
| U7 | the `poll` drain loop has no cap (the substitute holds 200 reports) | `rp2_u10` |
| U8 | `ReplayHandle::drop` ignores `lost` | `rp2_u07` |
| U9 | `UhdDevice::drop` frees the usrp first | `rp2_u08` |
| U10 | the lost check before the lock instead of under it | `rp2_u19` |
| U11 | `reclaim` frees the handle after the usrp | `rp2_u07` |
| U12 | the header checker's comparison loosened (a mutated literal inside its own function; a `usize` -> `u32` in the block would not compile) | `rp2_u05` |
| U13 | `replay_send` takes `control` | `rp2_u15` |
| U14 | `replay_connect` outside `control` | `rp2_u16` |
| U15 | `replay_open`'s STOP loop stops one port early | `rp2_u12`, `rp2_u18` |
| U16 | a lost code during open handled as a refusal (flag not set) | `rp2_u18` |
| U17 | `record` followed by a second restart | `rp2_u12`, `rp2_18` |

(The rev 1 `uhd.rs` `>=` row is dropped: `uhd.rs` calls `ReplayPoll::from_drained`.) Rust rows added in rev 2: `time_past` `>=` -> `>` (`rp2_27`); the pending count including the active command (`rp2_06`); one stale flag per device (`rp2_24b`); a backing store per port (`rp2_05b`); starvation reported at the end (`rp2_09`); starvation `queued_after` always 1 (`rp2_26b`); the drop check on a lost fake (`rp2_30`); `num_samps` unchecked (`rp2_17`); `buffer_bytes` and `num_samps` swapped (`rp2_08`). Rev 1's rows 15-17 move to `rp2_27` and `rp2_28` as those tests now say. Each row lands with its sub-step.

Every row's `old` must match exactly once through `anchor.py` (the C++ ones as exact substrings; the implementer chooses the smallest unique text and runs `rules.py` before reporting); `ERROR` rows (signals, timeouts) are not accepted: a row that can only die by a signal is rewritten to flip a returned code instead.

## 7. Sub-steps (each leaves the tree green; builds through `rdev.py`; `cargo fmt --all` before reporting)

| Sub-step | Content | Size (est., code + tests) | Spec text |
|---|---|---|---|
| 2a-1 | `src/replay.rs` (types, `REPLAY_QUEUE`, `ReplayPoll`, `ReplayWatch`); the trait methods and refusing defaults; `Bundle`; `fake_replay.rs`: config, `replay_open` (with STOP), `connect`, record/send/fullness/restart, play queue and chain, natural end, op_failed fault, report queue, loss; shared DRAM, alignment and bounds (`rp2_05b`, `rp2_17`), the two-length `ReplayPlay`, F4's closure (`rp2_12`-`rp2_14`); tests `rp2_01`-`rp2_18` | ~1 000 | UR-2, UR-2b |
| 2a-2 | STOP model, #142 state and the zero play, late play, STOP in [issue, at), DRAM underflow, left playing, drop-while-playing; tests `rp2_19`-`rp2_30` incl. `rp2_24b`, `rp2_26b`; the N3 scenario, the `time_past` fix, the lost-drop exemption | ~700 | UR-33b |
| 2a-3 | `cpp/replay.{h,cpp}`, `build.rs`, `uhd.rs` (declarations, `ReplayHandle`, the nine methods, `Kept`, `Drop` order), the recording substitute and `replay_open_from` seam, `rp2_u01`-`u19` (lock contract, `error_from_uhd_exception`, `streaming` flags, `build.rs` rerun triggers), the five hardware tests and rehearsals, `tests/common/replay_smoke.rs`, mutation rows, KL none | ~850 | UR-3, UR-3b, UR-35, UR-34 names, GZ-5 |

The stage is about 2 400 lines, so three sub-steps, each reviewed once by the self-review reviewer (the brief names the model) and committed on `work/8c-2a` by the orchestrator. The stage's own audit of existing tests: no test pins the method list of `Device` except `Minimal`'s defaults (extended in `rp2_16`); the 30 implementors compile unchanged; `ffi_tests` has three `UhdDevice { … }` literals that gain the `replay` field (one helper replaces them); `kept_count` tests count `KEPT` entries and still hold.

## 8. What this plan did not verify (INFERRED, and what decides it)

- The command FIFO's depth (U4) and the packet size of a Replay play (`packet_samples`): neither read; the fake's 32 and 1 996 are bounds for tests. Decided by reading `axi_fifo_short` and `REG_PLAY_WORDS_PER_PKT_INIT`, or by 8c-3.
- Which TX channel number maps to which Radio block and DUC for slots A and B (`ReplayLink.slot`, Q6): UHD's `multi_usrp_rfnoc` mapping was not read this run; the hardware smoke `hw_8c_replay_connect` prints the block ids it connected, and 8c-3's RF check (an onset on the intended channel) decides it.
- `rfnoc_graph` thread safety across the Rust control lock and the upload streamer (Q2): unmeasured; 8c-3 with a Module-path run (a 1 GiB upload on port 1 while port 0 plays).
- The fake's DRAM-underflow aftermath (R11) and the open-STOP aftermath of a left-playing port (R12): no bench observed them; no test depends on the INFERRED part (the plan pins only the UNDERFLOW tick and the state flag).
- That the C++ builds with `-Wall -Wextra -Werror` against UHD 4.10's headers (UHD headers are `-isystem`): the first thing the implementer does in 2a-3; if a header warning leaks, `-Werror` narrows to our file's own warnings.
- `op_failed::code()`'s number (U9): irrelevant while `play` gives it its own code; other functions pass it to the classifier.

## 9. Questions still open for the orchestrator (rev 1's eight are answered in your dispositions)

1. **Starvation offset for rates other than 1, 10 and 200 MS/s** (U14): recommend the nearest listed rate's offset, marked INFERRED, until 8c-3 sweeps it (a model choice with no user-visible effect).
2. **The recording substitute lives in the production C++ object** (about 80 lines, `selftest` names, a source scan that no production function calls it). Recommend yes: it is what makes call order, arguments, the lock barriers and the open-failure paths testable without a device.
3. **`rfnoc_graph` thread safety** (an upload `send` on one port concurrent with register and `play` calls on the other) stays INFERRED until 8c-3. The lock contract does not depend on it being safe; only the bench result does.

## 2a-3/2a-4 delta, rev 2

Rev 1 is `test-plan-2a3-rev1.md`. Rev 2 applies `plan2-dispositions.md` (Sol `sol-plan2-review.md` 6 majors, Neon `neon-plan2-review.md` 7 majors and 4 minors). Plan only: no code, no tree edit, no mutant run. Inputs as in rev 1: `design-note.md` (N:line), the tree at `bf12baeb` (FR = `crates/ezsdr-radio-uhd/src/fake_replay.rs`, D18 = `design/18-uhd-radio.md`), and the two reviews (S-Mn, N-Mn, N-mn). The UHD source marks are the note's and the reviewers' (`axis_replay.v`, `radio_tx_core.v`, `axi_rate_change.v` line cites are theirs; the dispositions ask the re-check to re-read the DUC mechanism). I read none of them myself.

What rev 2 changes, by finding:

| Finding | Landing in rev 2 |
|---|---|
| S-M1 / N-M1 (state after a starvation), and the reversal of `design-decision.md` discovery 3 | section 1: the radio has no `PolicyWait`; a port-level `stale` flag (set by a burst that ends without EOB: STOP cut, starvation, DRAM cut; cleared when an EOB passes). A command reaching the radio while stale streams at once, `at` ignored, no packet dropped. T4, T2, T15 and the oracle moves change (section 3) |
| S-M2 | section 1: the unread command FIFO and the read-ahead buffer are separate state; admission counts unread commands; the STOP walk uses the same read-ahead state. Rows T27-T28 |
| S-M3 / N-M4.1, 4.2 | one EOB handoff convention (X11, X3); rows T8, T8c list reports and spans at `end`, `end+1`, `end+2` |
| S-M4 / N-M3 | a drop is observable only in 2a-4; `Dropping` exists only for a late command; a STOP in a drop leaves what the block already read; rp2_a4_04 rewritten as two cases |
| S-M5 / N-M6 | X9 consumes the dry event; left-playing ports have no scheduled end; the cap counts per-packet TimeErrors; exact-cap and single-jump 1 MS/s cases |
| S-M6 | section 2b: the Provider's underflow classifier pair and STOP before an injected fault |
| N-M2 | X6 is `start = c` in 2a-3; T19, the Dropping charge and RP2A-121 move to 2a-4 |
| N-M3 (rest), N-M4.3-4.5 | section 3 oracle list rebuilt; the TimeError count for short commands and the 20 x 2 034 against 40 640 reconciliation (section 4); T11b, T1, rp2_27/27d moves |
| N-M5 | X15 `Continuous` vs `Chain`; the STOP-cut command's `dry`; a DRAM fault in `[dry, end)` |
| N-M7 and Sol's mutation notes | section 2 poll insertion at `(prev_op, x]` and at every command's `dry`; `Open` and `replay_playing` as ops; T17 with port 1 before port 0 and a tie; section 5 rows rewritten |
| N-m1..m4, Sol's evidence notes | model conventions marked as such; `unconfirmed` and `emitted` state named; `stop_samples` bound decided; extra 8c-2b rows; nits fixed |

Conventions: tick = master clock tick; ratio = ticks per sample (1 at 200 MS/s, 20 at 10 MS/s, 200 at 1 MS/s); `early` = 1 198 / 814 / 1 342 ticks at 200 / 10 / 1 MS/s (N F10); packet = 2 032 samples; D = 66 560 samples (FR:43); U = UNDERFLOW, A = BurstAck, TE = TimeError. `t` = the tick of a row's first operation. "Model convention" = a choice the bench has not fixed; "INFERRED" = a reading of the source or the bench; "VERIFIED" = the note's or a reviewer's reading of a source line or a bench row.

## 1. The state and the transitions

Per port:
- `fifo`: commands the block has not read yet (UHD admission is 32 of these, `replay_block_control.cpp:420-429`, S-M2).
- `buffer`: read-ahead, in samples, at most D from the radio's position (F2). A command leaves `fifo` when its last sample fits in the window. So admission counts the commands not yet fully inside the window, not all commands not yet radiated.
- `radio`: `Idle { since }`, `Waiting { cmd, at }`, `Dropping { cmd, until, te_left }` (a late command only), `Tx { kind, start, end, dry_fired, chain }` with `kind` = `Cmd` or `Continuous`/`Chain` for a left-playing port (no scheduled end).
- `stale: bool` (the DUC's no-time state, N-M1: VERIFIED in behaviour for STOP by #142 and item06; the mechanism VERIFIED by Neon from `axi_rate_change.v:262, 332, 401-432` and to be re-read by the re-check; for a starvation it is INFERRED, first item of the 8c-3 list).
Shared: the 128-entry report queue, the log (`Start`/`End` events when they happen), the DRAM, per-port `ended` (terminal report ids and their `confirmed` flag, for UR-33d) and per-port emitted segments (for `replay_emitted`) (N-m1).

`c` = the tick the FIFO front reaches the radio = max(issue, the radio's free tick). Free tick: `since` of Idle; the predecessor's `end` when chained or after a starvation; `end + 1` behind an EOB predecessor (convention E below). Advance(now) repeats until done: earliest pending event over all ports with tick <= now, ties by port then transition order; every `Device` Replay call (play, stop, poll, open, `replay_playing`, the resolved-view accessor) advances first; a poll drains only.

**Convention E (the EOB handoff, one boundary; model convention, INFERRED from IDLE -> TIME_CHECK -> TRANSMIT, N:142).** Behind an EOB predecessor ending at `e`: its A comes at `e + 1`; the next command is judged at `j = e` (late iff `at <= e`), and everything it causes (its TE, its first sample, its start) is at `e + 1`, after the A. So `at == e + 1` is on time (Waiting for 0 ticks, start `e + 1`), as `rp2_27b` (FR:1757) already asserts; `at == e` is late.

| # | State | Event | Guard | Next state | Report (tick) | Mark |
|---|---|---|---|---|---|---|
| X1 | Idle, not stale | front arrives, untimed | none | Tx(start = c; behind EOB `e + 1`) | none | F4 VERIFIED; the `e + 1` is convention E |
| X2 | Idle, not stale | front arrives, timed | at > j | Waiting; Tx from `max(at, c)` at `at` | none | F4 VERIFIED |
| X3 | Idle, not stale | front arrives, timed | at <= j | late: Dropping (2a-4) / zero-duration drop then Tx(start = c) (2a-3) | TE at `c` (`e + 1` behind EOB, after the A) | `>=` VERIFIED F4; the tick: convention E |
| X5 | Idle, stale | front arrives (timed or not) | any | Tx(start = c), `at` ignored, nothing dropped, even for <= 1 packet | none | stale -> streams: INFERRED for starvation (S10b), VERIFIED in behaviour for STOP (item06: 8 192 samples streamed) |
| X6 | Dropping | drop done (2a-4) | late command | Tx(start = c + n_te * 2034) with the rest; <= 1 packet: Idle, EOB gone (no ACK) | none | the 1-packet rule INFERRED (01-replay.md:229); in 2a-3 the drop takes no time: `start = c` |
| X7 | Tx | clock reaches `at` of a Waiting command | none | Tx(start = at) | none | F4 |
| X8 | Tx, no EOB | clock reaches `dry = max(end - early, start + 1)` | a successor is in `fifo` at that tick (play at `x < dry` has it there; `x == dry`: the dry event fires first, advance before act) | `chain = true`: the successor stays in `fifo` until `end` (it is not popped at `dry`), the U is not emitted | none | chaining F5 VERIFIED; `early` F10 VERIFIED; the `+ 1` floor and `issue < dry` are model conventions |
| X9 | Tx, no EOB | clock reaches `dry` | no successor | the event is consumed (`dry_fired = true`) | U at `dry`, `queued_after = len(fifo)` | F6/F10 VERIFIED; at `end` -> X10. One U however often it is polled |
| X10 | Tx, no EOB | clock reaches `end` | `chain` false | Idle(since = end), `stale = true` | none | stale: see above; radio Idle (S-M1's Idle is right for the radio itself, moot for timing) |
| X10c | Tx, no EOB, `chain` | clock reaches `end` | | next command Tx(start = end), `at` ignored (F5) | none | F5 VERIFIED |
| X11 | Tx, EOB | clock reaches `end + 1` | | Idle(since = end + 1), `stale = false` | A at `end + 1` | F8 VERIFIED; the event fires at `end + 1`, not `end` (N-M4.2: rp2_20, rp2_12b) |
| X12 | any | STOP at `s` | after advance | `fifo` purged (the unread); the buffer stays: its commands are cut where D samples from the radio's position run out (X13) | none by itself | F1 VERIFIED; the buffered data reaching the radio: S-M4, N-M3 |
| X13 | Tx / Waiting / Dropping | the cut | left >= budget | the command is cut (keeps its EOB, F3); everything behind in the buffer is cut with it | EOB: A at `cut + 1`, Idle, not stale; no EOB: U at `cut`, Idle, stale | cut-inclusive: model convention (D is a range, F9; F9 is time to confirmation, not a measured depth, S evidence note); a STOP-cut command's `dry` is `cut` (no `early`; 2a-4 item 4 is a bench item), so a play sent at `x < cut` chains and cancels the U (INFERRED, rp2_32) |
| X13s | any | STOP with nothing in flight | none | no change | none | F11 VERIFIED |
| X14 | Tx, first no-EOB command, DRAM fault tick `f` (after `after`, `f` may lie in `[dry, end)`) | clock reaches `f` | | cut at `f`, `stale = true`; the successor stays in `fifo` and arrives at `f` under X5 | U at `f`, `queued_after = len(fifo)`, never cancelled by a successor (`chain` cleared) | FakeFault doc (`device.rs:479-481`); the successor's behaviour INFERRED |
| X15 | open | a left-playing port | | `Tx { kind: Continuous }` (EOB semantics: the open's STOP gives A at `cut + 1`, Idle, not stale) or `Tx { kind: Chain }` (no EOB: U at `cut`, stale); no scheduled end event; not playing before `open` only if not configured | per X13 | FR:34-40, rp2_29; N-M5 |
| X16 | any | report event | queue full | oldest dropped | | F7 VERIFIED |
| X17 | any | poll | | no state change | drains; marks `ended` ids confirmed; an evicted terminal report stays unconfirmed, an evicted TE does not leave the port unconfirmed | UR-33d, rp2_30 (N-m1) |

The Provider surface is `(code, tick, channel, full)` (`replay.rs:60`); `queued_after` and the spans are test-log fields (S-M6).

## 2. The transition-table test

One test `rp2_t_transition_table`, in `fake_replay.rs`. A row is data: `{name, rate, ops: [(tick, Op)], expect_polls: [(tick, reports, full)], expect_spans: [(play_index, start, end, dropped_first, time_ignored)]}`; `Op` = `Play{port, num, at, eob}` | `Stop{port}` | `Open` | `Poll` | `Playing{port}` (the accessor `replay_playing`) | `AdvanceTo`. Spans come from the resolved view: a test accessor that clones the state and advances the clone to a horizon past every end (nothing is issued by it, the real state is not advanced).

Poll insertion (run 1 as written; run 2 polled):
- Run 1: ops, `AdvanceTo` the horizon, one final poll; plus the row's own Poll ops, each asserted at its tick as an exact `(reports, full)` prefix.
- Run 2: before each op at tick `x`, `AdvanceTo` and poll at every tick of `interesting` that lies in the half-open range `(prev_op, x]` (so `x` itself is included, N-M7), and once after the op. `interesting` = for every command: its `start`, `dry`, `end`, `end + 1` (and `at`), and every tick of the expected report list, each at e-1, e and e+1. Also `Playing{port}` after each op and before the first.
- Assertions: at every poll the reports returned so far equal the expected prefix at that tick (not only the concatenation, S evidence note), `full` is as expected, play admissions (Ok or QueueFull) equal run 1's, the resolved spans are identical, and `confirmed` after the last poll is identical.
- Exempt: T18 (a poll changes what the overflowing queue drops, on the device too); it has two expectations.
- A poll-order mutant therefore cannot pass by returning a report one tick early and one fewer later.

Rows. Rates as stated; `A.dry` etc. by the formulas of section 1. Lists are the full expected reports unless "spans" or a formula is given.

| Row | Sequence | Expected | Source |
|---|---|---|---|
| T1 | 200 MS/s: P(1000) then P(1000) at 0 (untimed, no EOB); variant: B timed with `at` in the past or far future | A [0,1000), B chained [1000,2000), `time_ignored` for the timed variant; one U at `B.dry = max(802, 1001) = 1001`; A's dry (1) cancelled | rp2_08 (corrected arithmetic, N-M4.5) |
| T2a/b/c | 1 MS/s: A = P(10 000) untimed at 0 (end 2 000 000, dry 1 998 658); B = P(10 000) untimed no EOB issued at `dry - 1`, `dry`, `dry + 1` | `dry-1`: B chained [2 000 000, 4 000 000), reports `[U@B.dry = 3 998 658]`; `dry`, `dry+1`: `[U@1 998 658, U@3 998 658]`: B arrives at `end` under X5, stale, no drop, no TE (starts 2 000 000, `time_ignored = true`) | rp2_09, 09h, 09i; the old PolicyWait/drop arm moves |
| T3 | O-M1 / N-M1 (200 MS/s): P(1000) at 0, optional poll at 0, P(1000) at 0 | `[U@1001]` with or without the poll | new; rp2_09d moves one tick |
| T3b | the same with the poll replaced by a `Playing` call or an `Open`-free accessor between the plays; A timed at 10 000 with the poll/Playing at 10 000; 1 MS/s with A of 6 samples (replaces the old STOP variant, N-m4) | the same independence | new |
| T4 | O-M2 (200 MS/s): A = P(1000, at=20 000); at `A.end - 3 = 20 997`: B = P(1000) untimed, then C = P(4 000, at = 10 021 000), both no EOB | A [20 000,21 000); B streams from 21 000 (stale, `time_ignored`, no drop); C chained from 22 000 to 26 000 (`at` ignored); `[U@20 001, U@24 802]` (`C.dry = max(26 000 - 1198, 22 001)`; B's dry cancelled by the chain) | new; reversal: not "C waits" |
| T4b | the same with C issued at `A.end + 1` (A already ended, stale) | C streams at once, `at` ignored; no TE, no drop | new |
| T5 | N-M2 (1 MS/s): A = P(1 000 000, EOB) at the radio; a late P(1000) behind it in `fifo`; STOP at 200 000 ticks in | `[A@13 512 001]`, no TE; B purged (it was not read: unread) | new |
| T6 | Minor 1 (200 MS/s): zero play P(8192, EOB) at 0 then P(1000) untimed at 0 | `[A@8193, U@8194]`; B starts 8 193 (convention E) | new |
| T7 | late on an idle, non-stale radio, `at` = now and now + 1 | `at = now`: TE@now, one-packet-or-longer per X3; `at = now + 1`: Waiting, no TE | rp2_27 (its short-remainder U moves one tick, `start + 1`, N-M4.3) |
| T8 | convention E at 200 MS/s: A = P(8192, EOB) at 0; B = P(1000, EOB) timed `at = 8191, 8192, 8193, 8194`; one row each | `8191`, `8192` (late): `[A@8193, TE@8193]`, a packet dropped (2a-4) or the zero-duration drop (2a-3), B's A absent if B <= 1 packet (dropped whole); `8193` (on time): `[A@8193]`, B [8193, 9193), B's A at 9194; `8194`: B Waiting, [8194, 9194), A at 9195 | rp2_27b, 27d; S-M3 |
| T8b | A = P(3 000, EOB) (1 MS/s) then late P(2 036, `at = end - 1000`, no EOB) | `[A@e+1, TE@e+1, U@e+2]` (the 4 left samples: dry floored at `start + 1`) | rp2_27d; moves one tick (N-M4.3) |
| T8c | TE at `now` behind an EOB command dropped whole (no ACK to wait for) | TE@now | N sequence 3 |
| T9 | STOP inside a long command, with and without EOB | EOB: A@cut+1; no EOB: U@cut; `cut = s + D * ratio` | rp2_21, 22 |
| T10 | budget at D-1, D, D+1 samples left of a 200 000-sample no-EOB command (200 MS/s) | `[U@198 802]`, `[U@200 000]`, `[U@199 999]` at 200 MS/s the note lists these; under cut-inclusive D-1 is not cut (U at its natural dry), D and D+1 are cut at `s + D`; exact ticks are written from section 1 at code time | Minor 2 |
| T11 | three held commands P(1000), P(30 000), P(1 000 000), all no-EOB at 0; STOP at 0 | the first two kept; the third cut 35 560 samples in; `[U@66 560]` at 200 MS/s; a fourth is purged | Minor 3 |
| T11b | 200 MS/s: P(20 000), P(46 560), P(10 000) no EOB; STOP at 0 | the second has `left == budget` and is cut (inclusive): `[U@66 560]`; the third purged. (Uncut would give `U@65 362`.) | N-M4.4 |
| T11c | zero play P(8192, EOB) then T = P(1 000 000, timed at 50 ms and at 100 ms), STOP at 0 | `[A@Z.end + 1, U@at + (66 560 - 8 192) * ratio]` in both rows | rp2_28b |
| T12 | STOP while waiting, with and without EOB | EOB: A@cut+1 (F8); no EOB: U@cut; budget counted from the first sample | rp2_28 |
| T13 | STOP after a starvation: (a) at the starvation report tick `dry`, (b) after the last sample | no new report in both (F11); (a) keeps the one U at `dry` | new |
| T14 | a play sent during a STOP's tail, at `cut - 500`, and at `cut` | `cut - 500`: chains behind the tail, the STOP's U cancelled; `cut`: U@cut then the play streams from `cut` (stale, no drop) | rp2_32 |
| T15 | #142: after a lease STOP, a timed play, with and without the closing zero play | without: streams at once, `at` ignored, nothing dropped; with: waits for `at`. Zero play streams all 8 192 samples (item06) | rp2_23, 24, 24b, 25; their 6 160 us moves to 8 192 us |
| T16 | DRAM fault with a successor queued: (a) fault in `[dry, end)` with the successor still in `fifo`; (b) fault then STOP then the zero play | (a) `U@f`, `queued_after = 1`, never cancelled; the successor streams from `f`; (b) the STOP cuts as a STOP cut, clears `dram`, the zero play closes | rp2_26, 26b, 32b; N-M5.3 |
| T17 | two ports: port 1's report earlier than port 0's, and a tie | order by tick, then port | rp2_19, 12b; S mutation note |
| T18 | 129+ reports | the 128 newest remain; two expectations (polled early, unpolled) | rp2_12 |
| T20 | `left_playing`: `Continuous` and `Chain` ports, `Playing` before and after `Open`, advance past 66 560 us and poll | `Continuous`: `A@cut+1`, not playing, not stale; `Chain`: `U@cut`, stale; no event is scheduled for them before `open` | rp2_29; N-M5.1 |
| T21 | refill sent in `[dry, end)` and at the seam, with polls at `dry`, at `end`, at the seam between | the T2 rows with polls inside `[A.dry, A.end)` | 8c-2b need |
| T22 | O sequence 1 / rp2_09f: A no-EOB 1000 samples, B untimed 1 s chained; poll inside `[dry, end)`; STOP | `U@s + D * ratio`, counted from the STOP, at 1 and 200 MS/s | rp2_09f |
| T23 | STOP, poll and refill at `dry`, `end` and the seam | combinations of T2 and T21 with a Stop op | 8c-2b need |
| T24 | a STOP in `[dry, end)` after the U at `dry` | no second U | N-M5.3 |
| T25 | admission (S-M2): a timed P(1000) far in the future at the radio, then 32 more P(1000), then one more | all accepted: they fit in the 66 560 window and leave `fifo`; with 32 commands of >= D samples the 33rd is `QueueFull`; STOP then: the buffered ones are cut at the budget, a genuinely unread successor (behind > D samples) purged | new; rp2_06, RP2A-09 re-anchored |
| T26 | two ports: port 0 stopped while port 1 plays; port 0 DRAM-faulted while port 1 plays; a double STOP during a tail | per-port isolation; the second STOP adds nothing | N-m3 (S14, S9) |
| T27 | a 2-command lease stopped before `at`, then the closing zero play (F5) | `[A@zero.end + 1]`, one U | N-m3 |

Every expected list is written by hand from section 1 and the cited note section, never read from the model. T10 and the exact ticks of T11/T25 are computed at code time from the transitions; the rows fix their shape and the boundary.

### 2b. The Provider's underflow classifier (S-M6)

The Provider sees `(code, tick, channel, full)`. Two tests in the table's file:
- `rp2_t_classifier_pair`: (i) a DRAM fault at `end - 500` ticks with a successor queued and (ii) the same single command faulted at `end - 500` with no successor, against (iii) an unfaulted single command with `starve_early_ticks = 500`. The poll results of (ii) and (iii) are equal on purpose: the plan states that case is ambiguous for any Provider and records it for the 8c-2b brief (the Provider treats it by the nominal-end rule of 01-replay.md §4.9, which is the Provider's decision, not the fake's); (i) differs from them only in the test-log `queued_after`, which the poll surface does not carry. The test pins that the fake does not leak `queued_after` into the poll.
- `rp2_32b` extended: STOP before the injected fault, then advance and poll past the fault tick (past 400 ms): no U at the fault tick (the fault is cancelled with the cut, `played` unchanged).

## 3. Existing tests: oracle, moved, retired

The 60 `rp2_*` tests of `fake_replay.rs` (FR:701-2122).

- **Unchanged oracle (assertions untouched; the swap must pass them):** rp2_08, 08b, 08c; rp2_09c, 09e, 09f, 09h; rp2_19, 20, 20b, 21, 22, 26, 26b, 27c, 28, 28b, 32, 32b, 33; and every test reading no timeline (rp2_02-07, 10-18, 01b, 03b, 03c, 04b, 04c, 11b, 11c, 16b, 30). Reading change only: spans come from the resolved view; rp2_06 and rp2_30 are re-read for T25 and the eviction rule.
- **Moved in 2a-3, by convention:**
  - Stale streams, no drop (X5), because a stale command used to drop its first packet and a <= 1-packet one was dropped whole: rp2_09b, 09i, 09j, 23, 24, 24b, 25 (the natural-end arm too), and any test of a command after a STOP/starvation/DRAM cut. Each such command's end (and an EOB command's A) moves later by `skip * ratio` (2 032 ticks at 200 MS/s, per sample at the rate), and the one-packet stale command now streams. rp2_24's 6 160 us moves to 8 192 us (item06). rp2_29 moves only if its stale arm drops.
  - One threshold `start + 1`: rp2_09d (its tick `at` to `at + 1`), rp2_27 (the short-remainder U), rp2_27d (U one tick later).
  - Untimed start behind EOB at `e + 1`: any test pinning it at `end`; named by failing-first.
  - Cut-inclusive: tests with `left == budget` (rp2_22, 28 at the boundary; named by failing-first).
  - DRAM cut then successor: the successor stale-streams instead of chaining; rp2_26 stays (it says it pins nothing about it, FR:1684), rp2_26b's `queued_after` stays.
  The failing-first run names the exact set; this list is by reading.
- **Helpers:** `plays`, `span`, `last_play`, `time_ignored` (FR:683-687, 1429-1433) and the ~24 `ReplayEvent::Play` patterns move to the resolved view.
- **Retire:** none in 2a-3 (the table rows have their own values; the orchestrator retires duplicates after the gate).

Failing-first for 2a-3 (the AGENTS rule: run the new tests on the unmodified `bf12baeb`, never stub production code), log `2a3-failing-first.log`: the table and the poll variant; expected to fail on T2b/c, T3, T3b, T4, T4b, T5, T6, T8, T8b, T11b, T13, T14 (cancel), T15, T16, T20, T21-T27, and on run 2 wherever a poll sits at a decision tick. Rows failing for another reason are reported.

## 4. 2a-4: the two fidelity items

Decided by the orchestrator in `design-decision.md`; marks as in the note.

1. **A late play drops packet by packet in device time, one TE per dropped radio packet** (F13). `Dropping` is entered only by a late command (X3), never by a stale one (X5; N-M3: a stale zero play must emit no TE).
   - Count: `n_te = ceil(skip * ratio / 2032)`, `skip = min(num, 2032)`: 20 at 10 MS/s, 1 at 200 MS/s, 200 at 1 MS/s; a 1 000-sample late play at 10 MS/s gives 10. INFERRED (the DUC splits an input packet into `ratio` radio packets); only 10 MS/s with a full packet is bench-backed, so the other counts are not hardware oracles (S evidence note).
   - Spacing 2 034 ticks (F13 VERIFIED); the drop ends at `c + n_te * 2034` (40 680 at 10 MS/s) rather than `c + skip * ratio` (40 640), so the last TE precedes the end (the 20 x 2 034 against 40 640 reconciliation, N-M3). The bench's RF start `c + 41 251..41 265` (after the first TE) leaves a 571-585 tick residual (transport and DUC latency, not modelled, bench item 7).
   - Tests: `rp2_a4_01` (10 MS/s, 20 TEs at `c + 2 034 k`, start `c + 40 680`), `_02` (200 MS/s: 1 TE), `_03` (1 MS/s: 200 TEs in one poll, the 128 newest kept, the older dropped, the port not left unconfirmed by the evicted TEs, a terminal U still present, N-m3d), `_05` (a 1-packet late EOB command: TE count per formula, dropped whole, no A), `_06` (a stale zero play: zero TEs).
   - STOP during a drop (rp2_a4_04 rewritten, S-M4/N-M3): (a) 10 MS/s, a late P(100 000), STOP after TE 5: TEs 6-20 of the packet still arrive (already buffered), then the tail streams to the budget cut and the U comes at `cut`, with the buffer charged from the dropped remainder (T19); (b) a buffered late play of <= 1 packet entirely dropped: STOP after TE 2 still gives the rest of its TEs and no samples. No sample or TE the block had already read is hidden.
   - T19 (a STOP with a drop in flight charges the dropped remainder; the cut lands `remaining_dropped_samples` earlier than the uncharged value) and RP2A-121 are 2a-4 only; in 2a-3 the drop takes no time and a same-tick STOP sees the state after the drop.
   - Oracle moves from 2a-4 (each by the drop's duration `n_te * 2034`, named by failing-first): the late-play tests rp2_27, 27b, 27d, T7/T8/T8b rows, rp2_09b-type tests of late commands, rp2_12b, rp2_24 where it is late, rp2_29; the stale ones do not move again.
2. **The STOP depth D is configurable.** `FakeReplayConfig::stop_samples` (default 66 560; the oracle uses the default). Decided here (N-m2): below one packet (2 032) is refused at `FakeReplayConfig` validation (a refusal test); the tests: `rp2_a4_07` at 70 177 (5 MS/s top, item06), `_08` at 71 122 (200 MS/s top in item09, N-m2) and `_09` at 70 100 at 1 MS/s, each asserting the cut tick for T10/T11's boundary shapes. Option 4 of the note (a cut reporting `early` before) is not in 2a-4; it is on the bench list.
3. The 8c-2b deadline rows (S-M6 handoff): `rp2_a4_10` (S9: a play that passes the lead check but reaches the radio late, several TEs, then one STOP); `rp2_a4_11` (S11/F1: two accepted leases, a loss while the first runs, further host calls refused, the accepted leases continue to their end, witnessed by `replay_emitted`/the log); `rp2_a4_12` (S8/F5/F7/N6: the whole close: the U, a delayed observation, the zero play, its A just inside and just outside `W(rate)` (the value from 01-replay.md; I did not read it, the brief names it), a missing ACK (`DropBurstAck`) and an ACK evicted by the other port); `rp2_a4_13` (1 MS/s late play then STOP: the STOP's U survives at the newest end of the queue after the 200 TEs).

## 5. Mutation rows (proposals; token anchors come with the code)

Current rows are RP2A-01..110 (108 in `mutations.json`).
- **Retire** (they mutate code the swap deletes, or the dropped conventions): RP2A-10 (`FIFO_DEPTH` constant; replaced by the admission row below), 11..22, 39, 40, 42..44, 55, 56, 58..76, 80, 83, 85..93, 96..98, 101..106, 108..110: about 62; each whose behaviour is still reachable is re-anchored on the new code. The rows on the stale-drop and the `PolicyWait` convention are retired outright (that behaviour is gone). `anchor.py` must find each retained row exactly once; RP2A-09 (depth 33) is re-anchored with the admission expression.
- **Stay:** 01..09 (09 re-anchored), 23..35, 38, 45..54, 57, 77..79, 81, 82, 84, 94, 95, 99, 107; 41 and 100 re-anchored on the emitted-segment history.
- **New (each with its killer; none equivalent by construction):**

| Row | Mutation | Killed by |
|---|---|---|
| RP2A-111 | advance's event test `tick <= now` to `<` (the dry event then misses a play at `dry`, so it chains) | T2b |
| RP2A-111b | X8's "successor present at `dry`" read as `fifo` empty | T2a, T1 |
| RP2A-112 | the floor `start + 1` to `start` | T3, T3b, rp2_09d |
| RP2A-113 | X3 `at <= j` to `<` | T7, T8 (`at = end`) |
| RP2A-114 | X11's tick `end + 1` to `end` | T8, rp2_20 |
| RP2A-115 | X1: the start behind EOB `e + 1` to `e` | T6 |
| RP2A-116 | X6: a <= 1-packet late command not dropped whole | T8, rp2_27c |
| RP2A-117 | X5: the stale flag not set at X10 (a starvation leaves the port not stale) | T2b, T4b |
| RP2A-118 | X11: the stale flag not cleared on an EOB end | T15 (with the zero play) |
| RP2A-119 | X12: the unread successor of a cut kept | T5, T11 |
| RP2A-120 | X13: `left >= budget` to `>` | T10, T11b |
| RP2A-121 | (2a-4) the dropped remainder not charged to the budget | T19 / rp2_a4_04a |
| RP2A-122 | X14: the DRAM report cancelled by a successor | T16(a) |
| RP2A-123 | X16 drop-oldest to drop-newest | T18 |
| RP2A-124 | ordering tick-then-port to port-then-tick | T17 (port 1 earlier, a tie) |
| RP2A-125 | `replay_play` without its advance | T2b run 1 (no earlier poll) |
| RP2A-126 | `replay_stop` without its advance | T22 (no poll before the STOP) |
| RP2A-127 | `replay_poll` without its advance | T2 run 1 (first observation after `end`) |
| RP2A-128 | `replay_open` without its advance | T20 (a second `Open` after an elapsed command, no poll) |
| RP2A-129 | `replay_playing` without its advance | T20 (`Playing` after the natural end, no other call) |
| RP2A-130 | `replay_poll` advances to `now + 1` | T3 run 2 (U appears a tick early) |
| RP2A-131 | the STOP walk from the block's first sample instead of the STOP | T22 |
| RP2A-132 | EOB dropped from a cut command | T9, T12 |
| RP2A-133 | X5: a stale command honours its `at` (Idle behaviour) | T4b, T15, T2b |
| RP2A-134 | X9: the dry event not consumed (a second U) | T13, T24 (poll twice at `dry`, once after `end`) |
| RP2A-135 | admission counts commands not radiated instead of not read | T25 |
| RP2A-136 | X13: the buffered commands also purged | T25 (STOP with buffered data) |
| RP2A-137 | X15: `Continuous` ends with U | T20 |
| RP2A-138 | X13s: a STOP with nothing in flight emits a report | T13 |
2a-4: rows for the drop's duration `n_te * 2034`, the TE count per packet, `stop_samples` honoured, the below-a-packet refusal, and a late command's TEs surviving a STOP.

## 6. The termination check of the advance loop

Each event consumes a command, a drop's TE, a report, or moves a port to a strictly later instant; left-playing ports have no scheduled end, so no `i64::MAX/4` event exists (S-M5, N-M5.1).
- `advance_bounded(now, cap)` with `debug_assert!(steps <= cap)`; `cap = 8 + 6 * commands + 6 * ports + sum(te_left over Dropping ports)` (the per-packet TEs of 2a-4, N-M6), so the 1 MS/s single jump (200 TEs from one late play, two ports) is within the cap, and so are 10 MS/s's 20.
- `rp2_t_advance_terminates`: (a) the longest sequences advanced to `now = 10^15`; (b) the exact-cap case: the cap computed from the known step count passes, `cap - 1` is `#[should_panic]` (so `<=` against `<` is killed); (c) the 2a-4 single jump (1 MS/s late play, one poll) returns the newest 128 reports without panic; (d) two polls at `dry` and one after `end` give exactly one U (X9).
- Row: the cap compared with `>=`, killed by (b); the assertion removed, killed by (b) panic test.

## 7. The 8c-3 bench list

1. After a starvation: does the port go stale (first item; X5, S10b)? After a DRAM cut and what the successor does (X14). #142's mechanism (the DUC reading), at 200 MS/s and one lower rate: a timed play straight after a starvation.
2. The chaining margin: `early` was measured only at lease 0.2 s, length 4 096 and three rates.
3. A play during a STOP's tail: does it chain and cancel the U (T14)?
4. STOP depth: whether a dropped packet uses the budget; D's distribution (4 096 grid in B7, off-grid in item09); samples against time across a timed gap; whether a cut's U comes `early` (discovery 4: D-1, D, D+1 would give 198 802, 198 802, 198 801); D's top (70 177 at 5 MS/s, 71 122 at 200 MS/s).
5. The radio's timing around an EOB (convention E): the time check and the untimed start one tick after the ACK; a one-packet EOB command dropped whole loses its ACK.
6. The drop's device time and TE count at 1 and 200 MS/s and for short commands; whether 200 TEs at 1 MS/s overflow the queue; the 20 x 2 034 against 40 640 reconciliation and the 571-585 tick residual.
7. Transport latency of about 0.49 ms (B7) is not modelled: `at == now + 1 tick` is on time in the fake.
8. Why a late host burst is dropped whole while a late Replay play loses one packet (rate or DUC); the cross-check list: the ACK at `end + 1`, late iff `>=`, the drop through `tlast` on both radios.
9. RF up to 1.55 ms after the STOP's U (decision discovery 5): bears on S8's record end. The `ep0` buffer unit (65 536).
10. The read-ahead window against the 32-command admission (T25): UHD frees slots as reads finish (S-M2).
11. Every hardware test whose expectation comes from these rules has the FakeDevice rehearsal in the default suite (AGENTS section 9): the table is that rehearsal.

## 8. Order and the closing checks

2a-3: failing-first log; implement; `cargo fmt --all`; rdev `cargo test -p ezsdr-radio-uhd` (default and `--features uhd`), clippy `-D warnings`, `rp2_` x 20, `rules.py --base ad4dc1b6` 0 problems; D18: UR-33b rewritten as the state machine of section 1 (the `PolicyWait` text and the "stale command drops its first packet" text replaced by the stale flag), UR-33c/33d adjusted, a Changes row; `design-decision.md`'s discovery-3 line is reversed in the landing record. Mutation rows are written, not run. 2a-4 follows the same list. 2a-5 (C++) keeps `test-plan.md` rev 3 section 4.3.

Not settled by the files I read: the exact set of moved tests (candidates only; failing-first names them), T10's/T11's/T25's numeric ticks (computed at code time), `W(rate)` for `rp2_a4_12`, and whether a stale command after a dropped-whole EOB leaves the port stale (rev 2 treats the dropped EOB as passing the DUC, INFERRED, bench item 5).
