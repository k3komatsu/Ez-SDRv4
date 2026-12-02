# 8b-3 test plan (phase A) — one PPS edge sets every device's time (§3.7, F3) — v3

v1 is `test-plan-v1.md`, v2 `test-plan-v2.md`. v3 applies `plan-dispositions.md` and `plan-dispositions-2.md` (the one re-check, `recheck-terra.md`, `recheck-opus.md`). There is no further plan review: phase B starts from this file.
Base: `work/8b3` at main `61fb96c6` (line numbers are that commit; nothing in either tree was touched; UHD v4.10.0.0 was read with `gh api`).
Design: `plan/phase8b/01-device-bundle.md` §3.1, §3.2, §3.7, §3.9 item 4, §3.10, §8, §9, §10, §13; Fable's M4; 8b-2 as landed.
Risk: risky (a lifecycle; the fake/hardware boundary; a refusal users see).
Landing: after the day-2 bench's records are placed. `place_measurement.py` `DEFINES` paths touched: `tests/hardware.rs` (3a: `set_time_zero(false)` at `:326, :745`; 3b: two `DeviceAuthority::new` calls; 3d: the new hardware tests) and `tests/common/measurement/multichannel.rs` (3a: two forwarding doubles). The step lands whole.

## v3 changes (each re-check finding → where it is addressed)

| Finding | What v3 does | Where |
|---|---|---|
| Terra M1 / Opus N1: device 0's set-edge wait is a "latch changed" wait and `p0` can already be 0 (a pending arm of an earlier attempt fires at the next attempt's first edge) | **Each attempt begins with `set_time_now(F)` on every device** (F = 1000 s), which cancels a pending arm and makes every un-applied latch and count ≥ F. `p0 ≥ F` always (checked); the set edge must read exactly 0. Opus's sequences A (a slow arm) and B (two late arms on device 0) are R19 and R9; | §0 P1, §3.1, §3.3, V14, R19, R9 |
| Terra new major 1: a stale `last_pps = 0` plus a count coincidentally near device 0's passes a follower that lost its PPS | The preset puts every un-applied count at ≥ F; R20 builds the coincidence on the fake (a follower whose count would read device 0's, no PPS) and must refuse | §3.1, R20 |
| Terra M2 (boundary wording; the edge identification premise) | One rule: a round **ends at or before** `lo + 950 ms` is judged, later is void; a bracket of **at most** 100 ms is accepted; spec, code, V7, V7b agree. The premise (the observed change is the set edge) now holds by the preset | UR-7b, §3.2, V7, V7b |
| Terra M3 / Opus: UR-7e claimed every lagging follower is refused | UR-7e states both sides: a lag longer than the arm's delivery is refused (one edge early), a shorter lag passes with the lead ≤ 10 ms; R18a, R18c pass, R18b and V13 refuse | UR-7e, R18a/b/c, V13 |
| Terra M6 / Opus M6: R17 (and R4) had no poll budget | `poll_budget` in R1, R4, R7, R8, R17, R19, sized to three attempts of two 1100-poll waits plus a margin | §5.4 |
| Terra new major 2 / Opus N2: R9 contradicted the order of the arms deadline and the straddle check | **The arms deadline is dropped** (a late arm of a voided attempt is cancelled by the next preset; the judgement refuses any device whose arm did not apply). The straddle check is the only arm-time void; R9 asserts its reason | §3.3, UR-7a, R9, V7c removed |
| Terra new major 3 / Opus minor: the root-age oracle `< 1 s` | D1/D2/D3 bound the age of the set edge from instants the test records: `10 ms ≤ age ≤ (time since the start of `new`) − 1 s + 5 ms` | §5.6 |
| Opus M5 residual: a Run refused before `prepare` never reaches `cleanup` | Verified path (§4.2): `assemble_manifest` reads `instance().sections` (`ending.rs:57-65`); `cleanup` is reached only for a fragment that called `prepare` (`ending.rs:265-270`, `pipeline.rs:622`). **A Module-only path exists**: `UhdRadio::render_time_check()` writes the row into `instance.sections` when the record is made — by `from_binding` when the Authority was built first, by the server after `DeviceAuthority::new` otherwise. No Kernel change. Tests: Validate-stage and prepare-stage refusals, server path | §4.2, C7, C7b, C7c |
| Setter (dispositions): `set_time_zero(bool)` → `set_time_now(ticks)` in 3a | Done in 3a, **with one scaffold**: between 3a and 3c the Authority's external path still needs UHD's own unknown-PPS call, so 3a keeps it as a temporary trait method `set_time_unknown_pps` with a default body (doubles need no forwarder) that 3c deletes with its FFI declaration. Not applied literally: removing the `true` branch in 3a would leave 3a–3b without an external-time path. Alternative the orchestrator may prefer: do the rename as the first commit of 3c | §1, §4.1, A9–A11 |
| Audit: count-keyed faults with an external time source | §9.3: four tests build an Authority with `time_source != internal`; all use `FakeConfig::default()` (no fault). Pinned by A10 | §9.3, A10 |
| Minors | `PpsOffset` signed with a floor (A6, sample instants fixed); the cost sentence is an ideal polling estimate; the diagnostic only names the reason, chosen once per attempt, never replacing an earlier more specific one; `time_check.last_pps` and `set_value` dropped (constant); the follower window dropped (implied by device 0's window plus `BOUND`); UR-7d's reasons as a list; R14 restated; every row's killer re-checked | §3.2, UR-7c, UR-7d, UR-30, R14, §5.5 |

## 0. What this plan settles, in one screen

| # | Point | Settled rule | Why (one line) |
|---|---|---|---|
| P1 | Preset, value, evidence | **Every attempt starts with `set_time_now(F)` on every device in list order; arm 0; per-device reset evidence = `time_now` inside device 0's bracket within `BOUND`, plus every latch `== 0`.** `F = 1000 s`. | The preset cancels a pending arm (`timekeeper_legacy.v:22-62`, INFERRED on the X300) and makes any latch or count of a device whose arm did not apply ≥ F, never 0 and never near device 0's. |
| P2 | Reads after the set edge | Judge a round only if it **ends at or before `lo + 950 ms`**; a set-edge bracket `hi − lo` over 100 ms is void. A void attempt **counts toward the 3**. | The next edge is after `lo + 1 s`. |
| P3 | Followers' edges | **No follower wait.** `pre[i]` (after the arms) and the latch at the check only choose the reason text. | The count is the evidence. |
| P4 | Arming straddling an edge | Straddle check first: device 0's latch read again after the arms; changed → void. **No arms deadline.** | A late arm is cancelled by the next preset; the judgement refuses an un-applied device. |
| P5 | N = 1, clock internal, time external | Same procedure; passes on a healthy device (the set edge's latch is exact whatever the oscillator does). INFERRED on hardware (D2). | `timekeeper_legacy.v:81-85`. |
| P6 | Edge waits | 1 ms host-clock sleeps; `poll_budget` turns a spin or an endless void loop into a panic in the unit test. | `host.rs` M2, M5. |
| P7 | A call that fails | Ends the procedure: `UR-7: device <i>: <message>`; no retry; `lost: true` marks every leaf. | The retry is for edge and arm anomalies. |
| P8 | `time_check` wiring | The Bundle holds the one record; `UhdRadio::render_time_check()` renders it into `instance.sections` when it exists. | §4.2. |
| P9 | Lock-failure text | `REFERENCE_DID_NOT_LOCK` at byte 0, text unchanged up to `succeeds (`, then `(device <i>: <UHD's text>)`. | Three pins and KL-1. |
| P10 | What the check cannot see | UR-7e: a leading follower within `BOUND`, a lagging one whose arm arrives after its own edge, a non-coherent 10 MHz. `BOUND` is one constant. | Increment check outside 8b-3. |

## 1. Sub-step split (each leaves the tree green)

| Step | Content | Visible change |
|---|---|---|
| 8b-3a | **Setter**: `Device::set_time_zero(at_next_pps: bool)` → `set_time_now(&self, ticks: i64)` in the trait, `UhdDevice`, `FakeDevice`, the Bundle and every double (~25), ~110 call sites `set_time_zero(false)` → `set_time_now(0)`; the scaffold `Device::set_time_unknown_pps()` (default body "not on this device"; `UhdDevice` and `FakeDevice` implement it, the Authority calls it for an external time source until 3c). **Bundle**: `len`, `set_sources_of`, `set_time_now_of`, `time_now_of`, `time_last_pps_of`, `set_time_next_pps_of` (one routing helper shared with the solo trait calls). **Fake**: `on_clock`, `FakeFault::{ArmLate, NoPps, PpsOffset}`, `LostOnCall` names three more methods, in-crate knobs. UR-2, UR-33 | none |
| 8b-3b | `DeviceAuthority::new(device, clocks, &[OneDevice])`, `epoch(&[OneDevice])` (N = 1 values), sources over the list in order, the device in the lock-failure tail, length check; callers (§9.2); `OneDevice::{new, internal}` | the lock-failure tail names the device (O3) |
| 8b-3c | `src/set_time.rs`; `new` uses it for two or more devices or a non-`internal` `time_source`; `epoch` for N ≥ 2, the new `set_by`; refusal text; `Bundle::record_time_check` and `UhdRadio::render_time_check`; the scaffold, `uhd_usrp_set_time_unknown_pps` and N8B3C-20 removed; UR-3, UR-6, UR-7, UR-7a…e, UR-30, §6 rows, EA-10, EA-16 | N = 1 external PPS by the procedure; refusal; `set_by`; `time_check` |
| 8b-3d | D1, D2, D3 and their rehearsals; UR-33 | none |

3a needs nothing; 3b needs 3a; 3c needs 3a, 3b; 3d needs 3c. Full mutation lists at every sub-step commit; a row whose killer changes is retargeted in that sub-step (§6).

## 2. UHD facts the plan relies on

| Fact | Status | Source |
|---|---|---|
| `set_ticks_now` writes `TICKS_CTRL = 0x1`, `set_ticks_next_pps` `0x2`, after the event time | VERIFIED v4.10.0.0 | `host/lib/usrp/x300/x300_mb_controller.cpp:112-128` |
| One control register holds the mode `{sync, pps, now}`; a write sets `armed`; the event fires on the next PPS edge (pps) or at once (now); a second arm replaces the first; **a `set_time_now` replaces a pending arm** (it fires at once and clears `armed`) | VERIFIED in `fpga/usrp3/lib/timing/timekeeper_legacy.v:22-62`; that the X300 image instantiates it: INFERRED | same |
| At a PPS edge `vita_time_lastpps` is the armed time when the arm fires there, else the running time plus one increment; reset value 0; an immediate set does not change the latch until the next edge | VERIFIED (`timekeeper_legacy.v:62-85`). Hardware: S3 and S4c `last_pps` = the set value exactly in 20/20 (`bench/2026-11-30-8b0/results/sync_check.jsonl`, `set_s = 1002`, i.e. a time of 1002 s was armed and read back, so a register holding ~1000 s works). Value 0 and a preset by `set_time_now`: INFERRED | same |
| A later latch is not exact (S3 run 4, S4c runs 1, 2, 4: up to 20 ticks) | VERIFIED (rows) | `sync_check.jsonl` |
| S4b refused 10/10 **by `sync_check`'s follower wait**, which the Module does not use; the Module's refusal rests on the follower's `time_now` | VERIFIED (rows); new rule INFERRED until D1 and an owner-run negative control | `sync_check.jsonl` |
| A UHD control call waits up to 1.0 s per try, 3 tries | VERIFIED | `host/lib/usrp/x300/x300_fw_ctrl.cpp:31-58, 131-158` |
| `uhd_usrp_set_time_next_pps` with no PPS returns success and the time never changes | VERIFIED (8b-2 plan §2) | `multi_usrp_rfnoc.cpp:831-854` |
| The Module's own FFI wrappers have **not** run on hardware (no `hw_pps_arm` row in `bench/`, `handoff.md`) | VERIFIED (search) | grep |
| N = 1, clock internal, PPS external | INFERRED (nearest evidence S3 run 4, S4c runs 1, 2, 4); D2 | rows |
| A follower whose PPS lags device 0's by more than its arm's delivery takes the arm one edge early; one that lags by less takes the next edge with device 0 | INFERRED from "the arm fires at the follower's next edge" | `timekeeper_legacy.v:51` |

## 3. The rules

### 3.1 Preset, value and reset evidence (P1)

- **Chosen.** At the start of every attempt `set_time_now(F)` is issued to every device in list order (an immediate set: no PPS needed). `F = 1000 s` (200 000 000 000 ticks at 200 MHz). Then the attempt arms `0`. Per device, after the set edge, with device 0's bracket `[ta, tb]`: every latch (device 0's included) is exactly 0; `ta`, `tb` lie in `[0, 1.1 s)`; every follower's `time_now` lies within `BOUND` of `[ta, tb]`.
- **Why `F`.** An un-applied device holds a count ≥ F + ~1 s and a latch ≥ F at its edges; device 0's count at the check is ≈ 10 ms. Any `F` above ~1.1 s would exclude the window; 1000 s is the magnitude `sync_check` armed on hardware 20/20 (VERIFIED), so the register width is not in question, and it keeps every un-applied count away from `[0, 1.1 s)` however the attempt's timing falls (a preset to 0 would leave an un-armed count of 1.01–2.01 s, partly inside the window).
- **What the preset does.** It cancels a pending arm of an earlier attempt, so the first edge of the next attempt reads `F + x`, never 0 (`p0 ≥ F`), and the set edge, when the arm applies, is a change to exactly 0. If device 0's first-edge latch is below `F` the preset (or its cancel) did not take effect: the attempt fails with `device 0: last_pps <v> at the first edge is below the preset time (the preset did not take effect)` (V14); a self-healing failure (the pending arm fired once; the next attempt presets again).
- **The follower's latch change** is a diagnostic only (§3.2).
- **Rejected:** a follower change-wait as a pass condition (v1: invisible retries); value 0 without a preset (v2: the stale-arm and stale-latch sequences of the re-check); an arms deadline (v2: it only relabelled a failure as a void and produced the stale-arm sequence).
- **Cost of the preset:** the setter moves to `set_time_now(ticks)` (3a, §4.1); on the fake a count of `F` makes count-keyed faults due (audit §9.3).

### 3.2 The bracket, the deadline, the diagnostic (P2, P3)

Poll = read device 0's latch, then sleep 1 ms of the host clock. `lo` = the host time the last poll that saw the old value **began**; `hi` = the host time the poll that saw the new value **ended**; the edge lies in `(lo, hi]`. For the set edge the initial `lo` is the start of the straddle re-read.

- A set-edge bracket **wider than 100 ms** voids the attempt (`hi − lo ≤ 100 ms` is accepted).
- A read round that **ends more than 950 ms after `lo`** voids the attempt and is not judged (`≤ 950 ms` is judged). A judged round whose bracket is crossed (`a ≠ b`) or wide (`tb − ta > 10 ms`) is read again, three rounds in all, then void.
- A void attempt counts toward the 3 and is recorded in `retried`; all-void refuses with the last reason.
- Order inside a judged round: latches (device 0, then followers in order) → device 0's window → each follower's bound, in device order. The attempt's reason is the **first** failing check; the diagnostic only rewrites that reason, and only for that device: a follower that fails, whose latch equals `pre[i]` (after the preset, an edge always changes a follower's latch, so "unchanged" means no edge reached it), is reported `device <i>: no PPS edge by the check (its last_pps stayed <t>)`. A later check never replaces an earlier reason. When the attempt passes the comparison is not consulted.

### 3.3 The attempt (P1–P4)

1. **Preset** `set_time_now_of(i, F)` for every device in list order.
2. Poll device 0's latch for a change (≤ 1100 ms): the first edge; none → fail `no PPS edge on device 0 within 1100 ms` (no arm issued). `p0` = the new latch; `p0 < F` → fail (§3.1).
3. Issue `set_time_next_pps_of(i, 0)` to every device in list order. **Straddle check**: read device 0's latch; `≠ p0` → void `an edge passed while the arms were issued`. Read each follower's latch `pre[i]`.
4. Poll device 0's latch for a change from `p0` (≤ 1100 ms): the set edge, bracket `(lo, hi]`. None → fail `no PPS edge on device 0 within 1100 ms`. Bracket wider than 100 ms → void.
5. Sleep 10 ms of the host clock (`SETTLE`), then the read rounds of §3.2.

### 3.4 Cost (an ideal polling estimate)

- **Polls (host clock):** first edge ≤ 1100 ms, set edge ≤ 1100 ms, settle 10 ms. An ideal healthy first attempt takes **1.01 s to 2.01 s**; this excludes the preset, the arms and the reads (device calls) and the Authority's setup after the procedure. A refusal: at most 3 × (1.1 + 1.1 + 0.01) = 6.63 s of polling (no PPS at device 0: 3.3 s).
- **UHD call time (separate, not bounded by these constants):** a control call waits up to 1.0 s per try, 3 tries (§2), so one call can take up to 3 s; a procedure makes about `N·(3 + attempts)` such calls. A late call makes its round void (the deadline) or, if it fails, ends the procedure; a sick link can exceed 6.63 s.
- The Python client has no connect timeout (`grep -n timeout python/ezsdr/_client.py`: only `wait(timeout=30)`).

### 3.5 What the check catches and does not (P10)

Preconditions (UR-7e): one PPS and one 10 MHz, coherent, reach every device. Caught: no PPS at a device; an arm that does not apply at the set edge (late or ignored); a follower whose PPS lags device 0's by more than its arm's delivery time (it takes its arm one edge early, V13, R18 pair); a follower whose PPS leads by more than `BOUND` (R18b). Not caught: a follower leading by at most `BOUND` (R18a); a follower lagging by less than its arm's delivery time (it takes the next edge with device 0; R18c); a PPS not coherent with the 10 MHz (the epoch would claim `Pps`); different 10 MHz references. The increment check (design §3.7 item 6) is outside 8b-3; `BOUND` is one constant and whether to tighten it is a separate owner question; V4, V5, R18b move with it.

## 4. Design of the pieces

### 4.1 Code

- **Trait (3a)**: `set_time_now(&self, ticks: i64)` replaces `set_time_zero`. `UhdDevice`: `uhd_usrp_set_time_now(h, full, frac, 0)` with `to_time_spec(ticks, mcr)`. `FakeDevice`: as `set_time_zero` was (fold, cancel the pending arm, `zero = host.now()`, the streamer resets) with `offset = ticks`. N = 1 with `time_source internal` calls `set_time_now(0)`. Scaffold (removed in 3c): `Device::set_time_unknown_pps(&self)` default "UR-2: set_time_unknown_pps is not on this device"; `UhdDevice` over `uhd_usrp_set_time_unknown_pps`; `FakeDevice` as the old `true` branch; the Bundle's solo forward; the Authority calls it when `time_source != internal`.
- **Bundle**: `len()`, `set_sources_of`, `set_time_now_of`, `time_now_of`, `time_last_pps_of`, `set_time_next_pps_of` (each `self.stamp(i, …)`); the solo trait calls are `_of(self.only("<call>")?, …)` through one helper; `record_time_check` / `time_check()` (3c).
- **`src/set_time.rs`** (3c): `ATTEMPTS = 3`, `POLL = 1 ms`, `EDGE_WAIT = 1100 ms`, `SETTLE = 10 ms`, `MAX_BRACKET = 100 ms`, `NEXT_EDGE_SAFE = 950 ms`, `BOUND = 10 ms`, `NEW_TIME_MAX = 1100 ms`, `READS = 3`, `SET_VALUE = 0`, `PRESET_S = 1000`. `set_time_at_one_edge(&Bundle) -> Result<TimeCheck, String>` (I/O) and pure `judge(&Read, pre, mcr, since_lo) -> Judged { Pass { delta }, Reread, Void(reason), Fail(reason) }`, `bracket_void(lo, hi)`, `first_edge_ok(p0, mcr)`. `TimeCheck { attempts, retried: Vec<String>, time_delta_ticks: Vec<i64>, rereads }` (`rereads` for unit tests; not in the row).
- **`DeviceAuthority::new(device, clocks, &[OneDevice])`** (3b/3c): length check; sources over the list; time: the procedure when `devices.len() > 1 || devices[0].time_source != "internal"` (3c), else `set_time_now(0)`; root and relations as today; on success `device.record_time_check(check)`.
- **`epoch(devices)`**: no procedure → `Arbitrary { …set_time_now:<args> }`; N = 1 with the procedure → `Pps` if `clock_source != internal`, else `Arbitrary`; N ≥ 2 → `Pps` (D-4); `set_by` = `ezsdr.radio.uhd.set_time_next_pps:<args>`, `;`-joined (O2, O6). `from_binding` calls the same function.
- **Fake (3a)**: `on_clock(config, host)`; `ArmLate(usize)` (the first `n` calls of `set_time_next_pps` apply one second late; ordinal); `NoPps`; `PpsOffset(i64 ns)` (positive: this device's edges come after the host's whole second, negative: before; the edge index is `k = ⌊(at − offset) / 1 s⌋` in `i128` nanoseconds, the edge instant `k·1 s + offset`, an instant before the clock's origin is clamped to 0 and the initial `pps_edge` is `k(zero)`, so no `Duration` underflows); `LostOnCall` accepts `"time_now"`, `"time_last_pps"`, `"set_time_next_pps"` (ordinal, through `lost_at`); `#[cfg(test)]` knobs: `slow_next_arm(d)`, `slow_latch_read_from(at, d)`, `slow_every_read(d)`, `fail_next_time_now(error)`, `poll_budget(n)` (the `n+1`-th `time_last_pps` panics "the procedure spun").

### 4.2 `time_check` reaches the Manifest whenever it was made (M5)

- **Path (VERIFIED).** The Manifest's `device` section is `instance().sections.clone()` read in `assemble_manifest` (`crates/ezsdr-kernel/src/coordinator/ending.rs:57-65`) for every Provider slot. `Provider::cleanup` is called only for a fragment that is both routed and in `prepared` (`ending.rs:265-270`, `routed`); a fragment enters `prepared` just before its `prepare` call (`pipeline.rs:622`); `run_cleanup` visits `reverse_order` from `routing()` (`run.rs:553-574`; routing is set at `pipeline.rs:315`). So a Run that ends at Validate (`pipeline.rs:285-293`, KC-7, KC-8), at Plan (`:302-323`), in `check_inputs`/`create_links`/`create_collector` (`:328`), or at an earlier fragment's `prepare`, never reaches the UHD `cleanup`, and `write_sections`/`cleanup` cannot carry the record. The Provider trait has no `&mut self` method before `prepare` (`module_api.rs:1083-1099`: `instance` and `coerce` take `&self`).
- **Module-only path.** The record exists before the Run (the Authority is built in the Assembly, before `coordinator::connect`). `UhdRadio::render_time_check(&mut self)` (public, idempotent) writes `device[i].time_check` into `self.instance.sections` from `self.device.time_check()`; it is called (a) at the end of `UhdRadio::from_binding` (the Authority-first builders: `tests/common/mod.rs:465`) and (b) by `catalogue.rs` right after `DeviceAuthority::new` succeeds (the radio-first builder, `catalogue.rs:144-152`; `ezsdr-server` is not the Kernel). The row is in `instance.sections` from then on, so the Manifest of any Run carries it, and `write_sections` keeps adding `rates_checked` to the row. No `cleanup` hook and no Kernel change: **no Kernel change is planned or needed**.
- **Residual (named):** a new builder that builds the radio first and forgets (b) leaves `null`; C6/C7c (server, radio-first) and C4/C7/C7b (`common::assembly`, Authority-first) pin both builders.

## 5. Tests

Conventions. **Rig** (in-crate): `clock = HostClock::manual()`; `let _hold = clock.drive()`; then `sleep_to(clock, S)` with `S = ⌊now⌋ + 1 s` (the clock runs from its creation, so its origin is not a recorded instant; pattern `device.rs:4821`); fakes are built **after** that on the shared clock (`zero = S`); every expected instant is `S + k` and every count `k·mcr` or `F + …` computed from `S`. The test thread, the clock's only participant, makes time pass only inside the procedure's sleeps: figures below are exact. Per attempt: preset at the attempt's start `t_p`; first edge the next whole second; set edge one second later; reads 10 ms after it; a passing first attempt ends at `S + 2.010`. `poll_budget` bounds `time_last_pps` calls on device 0 (3000 for one attempt, 7000 for three). In-crate rig tests are outside the `governance.rs` time scan. "Wall" is real time. Totals: in-crate rig tests ≈ 85 s (3a ≈ 17 s, 3c ≈ 68 s), parallel, longest ≈ 8 s; C-tests ≈ 24 s; existing tests that now pay a PPS edge ≈ 16 s.

### 5.1 8b-3a

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Wall |
|---|---|---|---|---|---|---|
| A1 | `bundle_per_device_methods_reach_their_device` (bundle.rs) | two `RecSpy` leaves | `len() == 2`; the five `_of` methods with index 1 (incl. `set_time_now_of(1, 7)`) reach leaf 1 only with unchanged arguments; leaf 0's log empty; errors carry `device == Some(1)`; a `lost: true` from `time_last_pps_of(1)` marks both leaves once | logs; errors | routed to leaf 0; stamped 0; `stamp` bypassed | none |
| A2 | changed: `bundle_of_one_forwards_every_trait_method_to_handle_0`, `bundle_singular_methods_refuse_on_two_devices` | unchanged table, `set_time_zero` row → `set_time_now(ticks)` row | the forwarded `ticks` equals the argument; solo calls are the `_of` calls on the only leaf and refuse on two as before | suite | a forwarded method that changes `ticks`; the two routes diverging | none |
| A3 | `fake_on_clock_shares_one_clock_and_a_bundle_accepts_it` | rig; two `on_clock` fakes | `same_clock` both ways; `Bundle::new` `Ok`; two `FakeDevice::new` manual fakes still refused; at `S+2.5` both `time_now` equal and both latches `2·mcr` | values | own clock; `zero` from another clock | 3.5 s |
| A4 | `fake_no_pps_freezes_the_latch_and_never_applies_an_arm` | rig; fake 0 healthy, fake 1 `NoPps`; both armed with `12 s + 0.25 s` at `S+1.5` | right after, fake 0's pending arm is `Some`, fake 1's `None` (in-crate state) while its call returned `Ok`; at `S+3.5` fake 0's `time_now` is `12.25 s + 1.5 s`, fake 1's equals 3.5 s and its latch is 0 | pending state; values | the arm stored; the latch advancing; an error from the arm | 4.5 s |
| A5 | `fake_arm_late_applies_the_first_n_arms_one_second_late` | rig; `ArmLate(1)`; arms at `S+0.4`, `S+2.6`, value `12 s` | call 1 pending at `S+1.5`, applied at `S+2.0`; call 2 applied at `S+3.0`; `ArmLate(0)` no effect | `time_now` | late for every arm; late by 0 or 2 s | 4 s |
| A6 | `fake_pps_offset_moves_the_latch_and_the_arm_edge` | rig; `PpsOffset(+5 ms)`, `PpsOffset(−5 ms)` | +5 ms: the latch changes at `S+0.005` and `S+1.005`; an arm made at `S+1.000` is pending at `S+1.004` and applied at `S+1.006`; −5 ms: an arm made at `S+1.000` is pending at `S+1.990` and applied at `S+1.996`; offset 0 identical to today; the clock origin never underflows (`S ≥ 1 s`, and a direct call at the clamped instant) | latch, `time_now` at those instants | the offset ignored by the arm or by `fold_at`; sign swapped; a `Duration` underflow | 3.2 s |
| A7 | `fake_lost_on_call_names_the_pps_path_methods` | `LostOnCall("time_now", 1)`, `("time_last_pps", 0)`, `("set_time_next_pps", 0)` | the named ordinal answers `lost: true`, `marked_lost()` true; the call before answers `Ok` | results | off by one; a method not wired | none |
| A8 | `fake_test_knobs_act_once_and_are_consumed` | the in-crate knobs | each once-knob acts on one call and is empty; `slow_every_read` on every call; `poll_budget(2)` panics on the third `time_last_pps` | host time; panic | a knob left set | 1 s |
| A9 | `fake_set_time_now_sets_the_count_cancels_an_arm_and_latches_the_edge_it_passes` (replaces `fake_set_time_zero_cancels_a_pending_arm` and the latch test; their names stay, see §6.5) | rig; an arm (`12 s`) at `S+0.5` (applies at `S+1.0`); a second arm at `S+1.2` (pending for `S+2.0`); `set_time_now(F)` at `S+1.4` | `time_now == F` at the call and `F + Δ` later; the pending arm is gone (`None`); `time_last_pps` is unchanged until the next edge and then `F + (edge − call)`; the edge passed is latched before the count changes | values | the count not set to `ticks`; the arm kept; the latch changed at the call | 2.5 s |
| A10 | `fake_a_far_set_time_makes_count_keyed_faults_due` | `Lost(1 s)` on a fake: `set_time_now(F)` then a call; again with `set_time_now(0)` | after `F` the call answers `lost: true`; after `0` it does not (until 1 s) | results | the fault changing meaning; this test pins the audit of §9.3 | 1.5 s |
| A11 | `ur_03_uhd_set_time_now_call_shape` (feature `uhd`, `ffi_tests`; docker) and `uhd_api.rs` | stub `uhd_usrp_set_time_now(h, full, frac, mboard)`; `ticks = 3 s + 0.25 s`; the header check gains the prototype | the stub saw `full == 3`, `frac == 0.25`, `mboard == 0`; the declaration equals the header's | stub args; strings | `full` as `mboard`; fractional part dropped | none |

Mutation rows: N8B3A-1 `set_sources_of` indexes leaf 0 → A1; N8B3A-2 `time_last_pps_of` stamps 0 → A1; N8B3A-3 `set_time_next_pps_of` skips `stamp` → A1; N8B3A-4 `on_clock` ignores its clock → A3; N8B3A-5 `NoPps` leaves `latched_at` unchanged → A4; N8B3A-6 `NoPps` stores the arm → A4; N8B3A-7 `ArmLate` ignores its count → A5; N8B3A-8 `ArmLate` applies at `+1` → A5; N8B3A-9 `PpsOffset` ignored by the arm edge → A6; N8B3A-10 sign swapped → A6; N8B3A-11 `LostOnCall("time_now", n)` off by one → A7; N8B3A-12 `set_time_now` keeps the pending arm → A9; N8B3A-13 `set_time_now` sets `offset = 0` → A9; N8B3A-14 the UHD `set_time_now` passes `ticks` as seconds → A11; N8B3A-15 a forwarded `set_time_now` alters `ticks` (retargets N8B2A-18) → A2.

### 5.2 8b-3b

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Wall |
|---|---|---|---|---|---|---|
| B1 | `ur_07_sources_are_set_in_list_order_device_0_first` (authority.rs) | two `RecSpy` with one shared log (a small `RecSpy` addition); `[internal/internal, external/external]`; (a) spy 1 `fail_next("set_sources", PLL text)`; (b) spy 0 | (a) the log is exactly `[d0 set_sources "internal" "internal", d1 set_sources "external" "external"]`, no time call on either leaf; the error starts with `REFERENCE_DID_NOT_LOCK` and ends `(device 1: …)`; (b) `[d0 set_sources …]` only; tail names `device 0` | shared log; error | reverse order; a time call before the sources; device index missing or off by one; prefix off byte 0 | none |
| B2 | `ur_07_a_device_list_of_the_wrong_length_is_refused` | two spies with one element; one with two | `Err` naming both counts; no leaf call | logs | the extra element ignored | none |
| B3 | changed: `ur_07_a_reference_that_does_not_lock_is_named` (fake.rs:4880), the server `UNLOCKED` tests (`protocol.rs:1719…`) | N = 1 `ReferenceDoesNotLock` | still `starts_with` the same text up to `succeeds (`; `contains("(device 0: ")` | error | the pinned text or KL-1 changed | as today |
| B4 | changed: every caller of §9.2 | mechanical | suite green | suite | a behaviour change at N = 1 | as today |

Mutation rows: N8B3B-1 sources last to first → B1; N8B3B-2 the tail loses the device → B1; N8B3B-3 the device before the prefix → B1, B3; N8B3B-4 length check removed → B2; N8B3B-5 device 1 set with device 0's element → B1.

### 5.3 8b-3c — the pure judgement (`set_time.rs` unit tests; no clock, no device)

`judge(read, pre, mcr = 200 000 000, since_lo)`; `Read { a, b, ta, tb, l, tn }`, followers from index 1; 10 ms = 2 000 000 ticks.

| # | Test | Input | Expected | Kills |
|---|---|---|---|---|
| V1 | `judge_passes_a_clean_read` | `a = b = 0`, `ta = tb = 2 000 000`, follower `l = 0`, `tn = ta`, `since_lo = 11 ms` | `Pass`, `delta = [0]` | an always-failing judge |
| V2 | `judge_demands_the_set_time_exactly_on_device_0` | `a = b` = 1, `mcr`, `2·mcr`, `F + mcr`, −1 | each `Fail("device 0: last_pps <a> is not the set time 0")`; 0 passes | `a % mcr == 0` (N8B3C-10: **killed here only**; at rig level the window also refuses) |
| V3 | `judge_demands_the_set_time_on_every_follower_and_names_the_lowest_failing` | three devices, `l = [0, 1]`, `[1, 0]`, `[1, 1]` | `Fail` naming device 2, device 1, device 1 | the follower latch check removed (N8B3C-11); index off by one |
| V4 | `judge_reads_again_when_the_bracket_is_crossed_or_wide` | `a ≠ b`; `tb − ta` = 2 000 000; +1 tick | `Reread`; `Pass`; `Reread` | the 10 ms direction or size |
| V5 | `judge_bounds_a_follower_s_time_now_by_BOUND_of_the_bracket` | `tn` = `tb + 2 000 000`, `tb + 2 000 001`, `ta − 2 000 000`, `ta − 2 000 001`, inside | `Pass`, `Fail("device 1: time_now differs from device 0's by <d> ticks (more than 10 ms)")`, `Pass`, `Fail`, `Pass`; `delta` the distance outside the bracket | `BOUND` size, one side, distance from `ta` alone (N8B3C-13) |
| V6 | `judge_windows_device_0_s_time_now` | `ta = −1`; `tb = 219 999 999`; `tb = 220 000 000` | `Fail("device 0: time_now <t> is not within 0 to 1.1 s of the set edge")`, `Pass`, `Fail` | the window removed or `<` vs `≤` (N8B3C-12) |
| V7 | `judge_voids_reads_that_end_more_than_950_ms_after_lo` | clean read, `since_lo` = 950 ms, 950 ms + 1 ns | `Pass`; `Void("the reads ended <ms> ms after the edge's bracket began (950 ms allowed)")` | the deadline's size or comparison (N8B3C-8, -9) |
| V7b | `an_edge_bracket_wider_than_100_ms_is_void` | `bracket_void(lo, hi)`, `hi − lo` = 100 ms, 100 ms + 1 ns | `None`; `Some("the set edge was only placed within <ms> ms (more than 100 ms)")` | the rule removed (N8B3C-8c) |
| V8 | `judge_orders_void_before_reread_before_fail` | (late and `a ≠ b`), (late and `a = 5`), (early, `a ≠ b` and `a = 5`) | `Void`, `Void`, `Reread` | precedence |
| V9 | `judge_names_its_reasons_exactly_and_keeps_the_first` | one row per reason of UR-7d; a round failing two checks | the exact strings; the first failing check's reason | text drift; a later check overwriting |
| V10 | `three_reads_without_a_bracket_are_a_void` | the read loop's pure part | after `READS` rounds `Void("every read crossed an edge or was wider than 10 ms")` | an unbounded loop |
| V11 | `the_diagnostic_names_a_follower_whose_latch_did_not_change` | follower 1 fails the bound, `pre = l = F + 5`; the same with `l = 0`; a **passing** follower with `pre = l` | `Fail("device 1: no PPS edge by the check (its last_pps stayed <t>)")`; `Fail("device 1: time_now differs …")`; `Pass` | the diagnostic on a pass; the diagnostic removed (N8B3C-5b, -5c) |
| V12 | `the_followers_time_now_is_the_reset_evidence_not_its_latch` | follower `l = 0` and `tn = F + 2·mcr`; and `tn = ta` | `Fail`; `Pass` | the judge reduced to latches (N8B3C-5) |
| V13 | `a_follower_that_took_its_arm_one_edge_early_is_refused` | follower `l = mcr`, `tn = ta + mcr` | `Fail("device 1: last_pps 200000000 is not the set time 0")` | the lag side of P10 at the judgement |
| V14 | `a_first_edge_below_the_preset_fails_the_attempt` | `first_edge_ok(p0, mcr)` with `p0 = 0`, `F − 1`, `F`, `F + mcr` | `Err("device 0: last_pps <p0> at the first edge is below the preset time (the preset did not take effect)")` for the first two, `Ok` for the rest | the check removed (N8B3C-5f) |

### 5.4 8b-3c — the procedure on fakes (in-crate; driven manual clock; rig of §5)

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Wall |
|---|---|---|---|---|---|---|
| R1 | `ur_07a_n1_external_pps_sets_the_time_at_one_edge` | N = 1 `external/external`, healthy; `poll_budget(3000)` | `Ok`; `time_check()` = `attempts 1`, `retried []`, `time_delta_ticks [0]`; the log is `set_sources external external`, then exactly one `set_time_now 200000000000` (F), then one `set_time_next_pps 0`, and no `set_time_unknown_pps`; `clock.now() == S + 2.010`; epoch `Pps { set_by: "ezsdr.radio.uhd.set_time_next_pps:<args>" }`; `now(root)` in `[0, 50 ms]` | log, record, clock, registry | the old path kept (N8B3C-20); no preset (N8B3C-5d); an arm of 1; arming before an edge; a spinning wait (panic at the budget, N8B3C-19) | 3 s |
| R2 | `ur_07a_n1_internal_clock_external_pps_passes_on_an_unlocked_clock` | N = 1 `internal/external`, `drift_ppm = 100` | `Ok`; epoch `Arbitrary { …set_time_next_pps:<args> }`; record as R1; one second later the latch is **not** a whole `mcr` multiple | record; one extra read | the check reading a later latch; epoch `Pps` | 4 s |
| R3 | `ur_07a_n1_internal_time_source_sets_the_time_at_once` | N = 1 `internal/internal`, `external/internal` | log `set_sources …`, then `set_time_now 0`; no `set_time_next_pps`, no `time_last_pps`; `time_check()` `None`; epoch `Arbitrary { …set_time_now:<args> }` | log | the procedure for an internal time source | ~1 s |
| R4 | `ur_07a_n1_without_a_pps_is_refused_after_3_attempts` | N = 1 `external/external`, `NoPps`; `poll_budget(7000)` | `Err` exactly `UR-7: the devices did not take one PPS edge after 3 attempts: no PPS edge on device 0 within 1100 ms`; three presets, **no** `set_time_next_pps`; no root registered | error; log | arming without an edge; a loop that does not stop (panic at the budget) | 4.5 s |
| R5 | `ur_07a_n2_healthy_passes_at_one_edge_and_both_devices_read_the_same_latch` | N = 2 `[internal/internal, external/external]` | `Ok`; `attempts 1`; `time_delta_ticks [0, 0]`; one preset and one `set_time_next_pps 0` per fake after its `set_sources`; both `time_now_of` equal; epoch `Pps` | records; logs | an arm to device 0 only (device 1's `time_now` ≈ F: refused); epoch `Arbitrary` | 3 s |
| R6 | `ur_07a_n2_a_late_arm_on_device_1_is_retried_and_passes_on_attempt_2` | as R5, fake 1 `ArmLate(1)`; `poll_budget(7000)` | `Ok`; `attempts == 2`; `retried == ["device 1: last_pps 200400000000 is not the set time 0"]`; two presets and two arms on each fake; final `time_delta_ticks [0, 0]`. Attempt 2's preset cancels device 1's pending late arm | record; logs | no retry; the retry unrecorded; a stale pending arm reaching attempt 2 | 5 s |
| R7 | `ur_07a_n2_a_late_arm_on_every_attempt_is_refused_naming_device_1` | as R5, fake 1 `ArmLate(usize::MAX)`; `poll_budget(7000)` | `Err` exactly `…after 3 attempts: device 1: last_pps 200398000000 is not the set time 0` (attempt 1 read `200400000000`); three presets and arms each | error; logs | 4 or 2 attempts; the first attempt's reason; device 0 named | 7 s |
| R8 | `ur_07a_n2_no_pps_on_device_1_is_refused_and_a_stale_zero_latch_does_not_pass` | as R5, fake 1 `NoPps`; `poll_budget(7000)` | `Err` ends `…after 3 attempts: device 1: no PPS edge by the check (its last_pps stayed 0)`; three presets and arms each | error; logs | the judge reduced to latches (device 1's stale 0 passes; N8B3C-5); the diagnostic missing | 7 s |
| R9 | `ur_07a_an_edge_that_passes_while_the_arms_are_issued_voids_the_attempt` | as R5, fake 1 `slow_next_arm(1 s)` (its arm ends at `S+2.000`, after device 0's edge) | `Ok`; `attempts == 2`; `retried == ["an edge passed while the arms were issued"]`; two presets and two arms each; final `time_delta_ticks [0, 0]` | record; logs | the straddle check removed (N8B3C-4); a void not counted | 5 s |
| R10 | `ur_07a_a_wide_bracket_is_read_again_inside_the_deadline` | as R5, fake 1 `slow_next_read(50 ms)` | `Ok`; `attempts 1`; `rereads == 1`; `clock.now() == S + 2.060` | record; clock | no reread; the bracket bound ignored | 3.1 s |
| R10c | `ur_07a_a_read_that_crosses_the_next_edge_is_void_and_the_next_attempt_passes` | as R5, fake 1 `slow_next_read(1.05 s)` (reads end at `S+3.060`, `lo = S+1.999`) | `Ok`; `attempts == 2`; `retried == ["the reads ended 1061 ms after the edge's bracket began (950 ms allowed)"]`; two arms each | record | the deadline removed (a read of the following edge judged) | 6 s |
| R11 | `ur_07a_a_lost_device_ends_the_procedure_and_marks_every_leaf` | as R5, fake 1 `LostOnCall("time_now", 0)` | `Err` starts `UR-7: device 1: ` with the fake's lost text; `marked_lost()` on both; one arm on fake 0 | error; `marked_lost`; log | retried; one leaf marked | 3 s |
| R12 | `ur_07a_a_failed_call_is_not_retried` | as R5, fake 1 `fail_next_time_now(error)` | `Err` is `UR-7: device 1: <the error>`; the knob is consumed; one arm each; neither fake lost | error; knob state | retried; a non-loss marked lost | 3 s |
| R14 | `ur_07a_n1_arms_that_apply_a_second_late_are_refused_not_passed` | N = 1 `external/external`, `ArmLate(usize::MAX)`; `poll_budget(7000)` | `Err` ends `…after 3 attempts: device 0: last_pps 200398000000 is not the set time 0` (attempt 1: `200400000000`); three presets and arms | error; log | a late arm passing at N = 1 | 7 s |
| R16 | `ur_07a_a_stalled_poll_voids_the_attempt_by_the_edge_bracket` | as R5, fake 0 `slow_latch_read_from(S+1.990, 200 ms)` | `Ok`; `attempts == 2`; `retried == ["the set edge was only placed within 201 ms (more than 100 ms)"]` | record | the bracket rule removed (N8B3C-8c) | 5 s |
| R17 | `ur_07a_n2_every_attempt_void_is_refused_after_exactly_3_arms` | as R5, fake 1 `slow_every_read(950 ms)`; `poll_budget(7000)` | `Err` exactly `UR-7: the devices did not take one PPS edge after 3 attempts: the reads ended 961 ms after the edge's bracket began (950 ms allowed)`; three presets and arms each | error; logs | a loop that does not charge voids (the budget panics; N8B3C-14, -15) | 8 s |
| R18a | `ur_07e_a_follower_whose_pps_leads_by_5_ms_passes_the_stated_limit` | as R5, fake 1 `PpsOffset(−5 ms)` | `Ok`; `attempts 1`; `time_delta_ticks == [0, 1 000 000]` | record | the limit silently tightened | 3 s |
| R18b | `ur_07e_a_follower_whose_pps_leads_by_more_than_BOUND_is_refused` | as R5, fake 1 `PpsOffset(−10.000005 ms)`; `poll_budget(7000)` | `Err` exactly `…after 3 attempts: device 1: time_now differs from device 0's by 2000001 ticks (more than 10 ms)`; three arms each | error | the bound loosened (N8B3C-13) | 7 s |
| R18c | `ur_07e_a_follower_whose_pps_lags_by_less_than_its_arm_delivery_passes_the_stated_limit` | as R5, fake 1 `PpsOffset(+0.5 ms)` and `slow_next_arm(2 ms)` (its arm arrives after its own edge, so it takes the next one with device 0) | `Ok`; `attempts 1`; `time_delta_ticks == [0, 100 000]` | record | the lag side silently refused or silently tightened | 3 s |
| R19 | `ur_07a_n1_two_late_arms_then_a_good_one_pass_on_attempt_3` | N = 1 `external/external`, `ArmLate(2)`; `poll_budget(7000)` | `Ok`; `attempts == 3` exactly; `retried == ["device 0: last_pps 200400000000 is not the set time 0", "device 0: last_pps 200398000000 is not the set time 0"]`; three presets and arms. Each attempt's preset cancels the previous late arm: without it attempt 3's first edge would fire the pending arm, read 0 as `p0`, and the correct reset 0 → 0 would be invisible (refused `no PPS edge on device 0`) | record; log | the preset removed (N8B3C-5d); a stale arm reaching the next attempt | 7 s |
| R20 | `ur_07a_a_follower_that_lost_its_pps_cannot_pass_on_an_old_count` | as R5, fake 1 `NoPps`, its count set (in-crate `set_time`) to `−2 s` at `S` so that without a preset it would read device 0's count at the check; `poll_budget(7000)` | `Err` ends `…device 1: no PPS edge by the check (its last_pps stayed 0)`; three presets each | error | the preset removed or not applied to followers (N8B3C-5d, -5h): the follower's stale latch 0 and coincident count pass | 7 s |

R13 (the order of the sources before any time call over both leaves) is B1's shared log plus R5's per-fake logs. R15 (a spin) is R1's `poll_budget` panic.

### 5.5 8b-3c — Authority, Provider, Manifest, server

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Wall |
|---|---|---|---|---|---|---|
| C1 | changed: `ur_07_the_root_s_epoch_is_the_pps_edge_with_external_sources` (fake.rs:472) | five (clock, time) pairs, N = 1 | `set_by` `…set_time_next_pps:<args>` for the three external-time pairs; internal-time pairs keep `set_time_now`; epochs as before | registry | old `set_by`; epoch changed | 3 × 2 s |
| C1b | `ur_07_the_epoch_of_two_devices_is_pps` (authority.rs, pure) | `epoch(&[a, b])` for `[int/int, ext/ext]`, `[ext/ext, ext/ext]`, `[int/int, int/int]` | `Pps`, `set_by` ends `:<a.args>;<b.args>` | value | N ≥ 2 as N = 1 | none |
| C2 | changed: `ur_07_the_time_is_set_at_the_next_pps_with_an_external_source` (fake.rs:463) | N = 1 `internal/external` | `set_sources internal external` precedes `set_time_next_pps 0`; no `set_time_unknown_pps` | log | order swapped; the old call | 2 s |
| C3 | `ur_06_the_provider_accepts_its_own_authority_s_root` | five pairs through `spec_run` with the profile's own sources | each Run starts and ends, none `Failed { stage: Prepare }` | termination | the Provider's `epoch` by another rule | 3 × 2 s |
| C4 | `ur_30_the_device_row_records_the_time_check` | `spec_run`, `external/external` and `internal/internal`, after `finish` | external: `device[0].time_check` has exactly the keys `method, attempts, retried, time_delta_ticks`, `method == "next_pps"`, `attempts == retried.len() + 1` (this thread is not driven: no `attempts == 1`); internal: `null` | Manifest | record not written; a key missing | 2 s |
| C5 | `ea_07_a_fake_without_a_pps_is_refused_with_the_ur_7_text_and_not_reopened` (protocol.rs) | counting `open_device` returning a manual-clock `NoPps` fake, `time_source = external` | `Refused`, message exactly `EA-7: radio: UR-7: the devices did not take one PPS edge after 3 attempts: no PPS edge on device 0 within 1100 ms`; the opener ran once | error; counter | reopened; text wrapped differently | 3.3 s |
| C6 | changed: `ea_07_the_uhd_authority_takes_the_binding_s_sources` (protocol.rs:1639) | `clock_source` external and internal, `time_source` external, `finish` | `root_epoch` has the new `set_by`; the log has the preset and `set_time_next_pps 0`; **`device[0].time_check` is an object** (radio-first builder) | response; Manifest | (b) of §4.2 missing in the server | 2 × 2 s |
| C7 | `ur_30_the_time_check_survives_a_run_refused_at_prepare` | the UR-6 negative setup (`authority_args` differing), `external/external` | Manifest `Failed { stage: Prepare }`; `device[0].time_check` an object | Manifest | the row written only at `cleanup` | 2 s |
| C7b | `ur_30_the_time_check_survives_a_run_refused_before_prepare` | `external/external`; a Spec the admission refuses (KC-7: for example a request outside a declared capability) through `spec_run_ended` | the termination is `Failed` at stage **Validate or Plan** (asserted, so the UHD `prepare` was never called); `device[0].time_check` an object | Manifest | rendering only in `cleanup` or `write_sections` (N8B3C-28) | 2 s |
| C7c | `ea_07_a_connect_refused_before_prepare_still_records_the_time_check` (protocol.rs) | the server (radio-first), `time_source = external`, `initial` that makes the Run fail at Validate or Plan; read `manifest.json` | the `ended` error and a `manifest.json` whose `device[0].time_check` is an object | manifest file | (b) of §4.2 missing | 2 s |
| C8 | extended: the server reopen test (`protocol.rs:1753`) | first open's fake `ReferenceDoesNotLock`, the replacement healthy with `time_source = external` | the Manifest has `timing { reopened_on_unlock, first_error }` and the replacement's `device[0].time_check` object | Manifest | the record from the first Bundle | 2 s |

Mutation rows (3c; Rust token anchors, smallest unique text): N8B3C-1 `SET_VALUE = 1` → R1; N8B3C-2 arms to device 0 only → R5; N8B3C-3 the first edge wait skipped → R1; N8B3C-4 the straddle check removed → R9; **N8B3C-5 the judge uses latches only → R8, V12**; N8B3C-5b diagnostic removed → V11, R8; N8B3C-5c diagnostic consulted on a pass → V11; **N8B3C-5d the preset removed → R19, R20, R1**; N8B3C-5f the `p0 ≥ F` check removed → V14; N8B3C-5h the preset skipped for followers → R20; N8B3C-6 the set-edge wait removed → R1; N8B3C-7 the reread loop removed → R10; N8B3C-8 the reads' deadline removed → R10c, V7; N8B3C-8b the deadline `>` → `>=` → V7; N8B3C-8c the bracket rule removed → R16, V7b; N8B3C-10 `a != 0` → `a % mcr != 0` → V2 (rig level near-equivalent: the window refuses); N8B3C-11 the follower latch check removed → V3; N8B3C-12 device 0's window removed → V6; N8B3C-13 `BOUND` 10 → 100 ms → V5, R18b; N8B3C-14 `ATTEMPTS` 3 → 2 and → 4 → R7, R17; N8B3C-15 a void not charged → R17 (budget panic), R9; N8B3C-16 a failed call retried → R12; N8B3C-17 a lost call retried → R11; N8B3C-18 the reason names `device 0` always → R7, R8; N8B3C-19 the edge wait does not sleep → R1 (`poll_budget` panic, a unit test); N8B3C-20 `new` keeps `set_time_unknown_pps` for an external source → R1 (**retired in 3c** with the scaffold); N8B3C-21 `record_time_check` not called → C4, C6; N8B3C-22 `render_time_check` not called by `from_binding` → C4, C7, C7b; N8B3C-22b not called by the server → C6, C7c; N8B3C-23 the text says `2 attempts` → R7; N8B3C-24 the server reopens on `contains("UR-7")` → C5; N8B3C-25 `epoch` N ≥ 2 as N = 1 → C1b; N8B3C-26 the Provider keeps the old epoch rule → C3; N8B3C-27 the `set_by` verb unchanged → C1; N8B3C-28 the row written only in `cleanup`/`write_sections` → C7b, C7c; N8B3C-29 the record taken from a second copy → C8. **Dropped:** the arms-deadline rows; "follower latch compared with `a`" (equivalent once `a == 0`).

### 5.6 8b-3d — hardware tests and rehearsals

Hardware tests go in `tests/hardware.rs`, each directly under the exact line `#[ignore = "needs a USRP: see plan/phase7/bench.md"]` (GZ-8). The second device's variable is read only in `hardware.rs` (`EZSDR_UHD_ARGS1`, O5); helpers take argument strings. A `#[test]` fn may not contain `.time_now(`, `.host(`, `thread::sleep`, `Instant::now`, `.elapsed(` or `recv_timeout(` without a `TIME_ALLOWED` row (`governance.rs:444`): waiting and reading live in `tests/common/set_time.rs`.

**The set edge's age (rule-derived).** The test records `T0` = the real instant just before `DeviceAuthority::new` and reads `time_now_of(0)` right after it returns, stamped `T1` before and `T2` after the read. The set edge is at least 1 s after `new` started (preset, then a first edge, then the set edge one PPS period later) and device 0 counts from it, so `age = time_now_of(0)` satisfies `10 ms ≤ age ≤ (T2 − T0) − 1 s + 5 ms` (the 10 ms settle precedes every read; 5 ms covers the PPS period against the host clock). This holds however many attempts it took (a later attempt only makes the edge later) and however slow the Authority's setup after the reads was.

| # | Test | Rig | Assertion (all from the rule) | Rehearsal on fakes (default suite; the same helper) |
|---|---|---|---|---|
| D1 | `hw_time_set_two_devices_daisy_chain` | `EZSDR_UHD_ARGS` (device 0, the source), `EZSDR_UHD_ARGS1`; `ezsdr_radio_uhd::open` each, `Bundle::new`, `DeviceAuthority::new` with `[internal/internal, external/external]` through `open_with_pll_retries`; nothing transmits | `Ok`, `attempts ≤ 3`; the age bound above; a **fresh comparison**: `time_now_of(1) − time_now_of(0)` read in a device-0 bracket ≤ 10 ms, within 10 ms; prints `S3m run=<n> attempts=<k> retried=<…> time_delta_ticks=<…> age_ticks=<…> VERDICT=PASS` or `REFUSED` with the reason; fails on `REFUSED` or a failed assertion | `rehearsal_hw_time_set_two_devices`: two fakes on a shared driven clock: healthy (`PASS`, attempts 1); `PpsOffset(−5 ms)` (passes; the fresh comparison reads 5 ms); `PpsOffset(−10.000005 ms)` (`REFUSED`); `ArmLate(1)` (attempts 2); `NoPps` on device 1 (`REFUSED`) |
| D2 | `hw_time_set_one_device_with_an_external_pps` | device 1 alone as a `Bundle` of one; device 0 opened first and left idle as the source (REF/PPS OUT on while open); `external/external` then `internal/external` | each `Ok`, `attempts ≤ 3`, epochs `Pps` and `Arbitrary`, the age bound; then up to **3 later edges** read with a **1.5 s host deadline each**; a missing edge ends the reads and prints `incr=none` (INFO; later latches are inexact, S4c; never a verdict) | `rehearsal_hw_time_set_one_device`: one fake: `external/external` (`Pps`), `internal/external` with `drift_ppm = 100` (`Arbitrary`; `incr` not a whole second, ignored by the verdict), `NoPps` (`REFUSED`; the `incr` reads exit at once) |
| D3 | `rehearsal_hw_time_set_verdict_*` (pure, fake.rs) | the helper's verdict over synthetic readings | `PASS` iff `Ok`, `attempts ≤ 3`, the age in bounds and the fresh comparison within 10 ms; both sides: `attempts` 3 / 4; age `10 ms` / `10 ms − 1 tick`; age `(T2 − T0) − 1 s + 5 ms` / `+1 tick`; comparison 2 000 000 / 2 000 001 ticks; `Err` → `REFUSED` | a threshold loosened in the helper (N8B3D-1…3) |

Mutation rows 3d: N8B3D-1 the verdict accepts `attempts = 4`; N8B3D-2 the age upper bound is `T2 − T0`; N8B3D-3 the fresh comparison dropped → D3.

## 6. Retargets, leftovers and the sub-step order

### 6.5 Existing rows whose anchor or killer changes (search over `plan/maintenance/tools/mutations.json`, 3476 rows)

| Row | Where | Sub-step | Action |
|---|---|---|---|
| N8B2A-18 | `bundle.rs` a forwarded `set_time_zero` inverts its argument | 3a | **retired** (the argument is gone); replaced by N8B3A-15 |
| N8B2A-22 (and N8B2A-2, -3, -4 if their expressions move) | `device.rs` the fake's PPS arm edge | 3a | re-anchor against the diff that adds `ArmLate`/`PpsOffset` |
| N8B2A-23, N8B2A-24, N67F-17 | `device.rs` `set_time_zero` / `StepBack` latch rows | 3a | re-anchor on `set_time_now`; **the killer tests keep their names** (`fake_a_count_change_by_set_time_zero_or_a_step_back_latches_the_edge_it_passes_first`, `ur_33_an_orphan_does_not_outlive_its_origin_a_time_zero_or_a_spec_change`, `fake_set_time_zero_cancels_a_pending_arm`): renaming them would change UR-33's *Test:* lists and the rows' filters for no behaviour; the word "zero" stays as the historical name of the concept |
| J35, J63, J67 | `authority.rs` the `epoch` branches | 3b, 3c | re-anchor in 3b; killer expectation changes in 3c |
| J36, J66, J44 | `provider/mod.rs` the `epoch(&clock_source, …)` call | 3b | re-anchor on `epoch(std::slice::from_ref(&one))` |
| J37 | `ezsdr-server/src/lib.rs` | 3c | killer changes expectation |
| N8B2B-13, N8B2B-16 | `catalogue.rs` | 3b | re-anchor on the `from_ref(&one)` call |
| N8B2C-3 | `provider/mod.rs` the `time_check` `null` insertion | 3c | stays; C4 adds the filled side |
| P901, P1013, P1011 | `tests/common/mod.rs`, `multichannel.rs` | none | unchanged (prefix only) |
| N8B3C-20 | the scaffold's caller | 3c | retired with the scaffold |
| spec §8 "U07" (`design/18:798`) | killer `ur_07_the_time_is_set_at_the_next_pps_with_an_external_source` | 3c | the test keeps its name (C2) |

All anchors are checked against each sub-step's actual diff with `anchor.py` before the full lists run.

### 6.6 Leftovers (AGENTS §9 maintainability 4)

| Leftover | Sub-step | Disposition |
|---|---|---|
| `set_time_zero(at_next_pps)`, its ~25 doubles, ~110 call sites, the fake's `true` branch with `sleep_ticks(wait)` (`sleep_ticks` stays: three other users), the comment at `device.rs:5015` | 3a | replaced by `set_time_now(ticks)`; mechanical, compile-checked, a bulk edit for a cheap model (`device.rs` 70, `fake.rs` 18, `bundle.rs` 4, `hardware.rs` 2, `d9.rs` 1, `pps.rs` 3 call sites; forwarders listed in v1 §5.6) |
| The call-log strings `set_time_zero now` / `set_time_zero pps` read by `fake.rs:466` and `protocol.rs:1659` | 3a, 3c | re-pinned in 3a to `set_time_now 0` / `set_time_unknown_pps`, again in 3c (C2, C6) |
| `Device::set_time_unknown_pps` (scaffold), its `UhdDevice` and `FakeDevice` bodies, the Bundle forward, `uhd_usrp_set_time_unknown_pps` declaration (`uhd.rs:150`, use `uhd.rs:876`), N8B3C-20 | 3c | removed; `sync_check.c:405` keeps its own call |
| The trait's solo `set_sources`, `time_last_pps`, `set_time_next_pps` on `Bundle` | — | stay (trait methods); after 3a they are `_of` calls through one helper (A2) |
| The fake's initial `pps_last = 0` ("creation counts as an edge at count 0") | — | stays: it is what makes R8, R20 and V12 meaningful |

## 7. Spec text (rule format; each *Test:* line indented under its rule; rationale goes in the Changes rows)

Applied with each sub-step's code; `rules.py --base <step start>` must pass.

**UR-2** (3a) — in the method list `fn set_time_zero(&self, at_next_pps: bool)` becomes `fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError>;  // the time to ticks, at once` and, until 3c, `fn set_time_unknown_pps(&self) -> Result<(), DeviceError>;  // the default body answers "not on this device"` (deleted in 3c). Replace the closing sentence of the `Bundle` paragraph (`design/18:111`) by:
> `Bundle::len()` is the number of devices. `Bundle::ref_locked_of(i)`, `set_sources_of(i, clock, time)`, `set_time_now_of(i, ticks)`, `time_now_of(i)`, `time_last_pps_of(i)` and `set_time_next_pps_of(i, ticks)` read or set device `i`, stamp the error they return with `i`, and a `lost: true` answer marks every device lost (UR-29).
> `Bundle::stream_device(dir, stream)` is the device a stream was opened on, while it is open, and `None` otherwise.
>   *Test:* `bundle_per_device_methods_reach_their_device`, `bundle_of_one_forwards_every_trait_method_to_handle_0`.

**UR-3** (3a, 3c) — add `set_time_now`'s call shape: "`set_time_now` calls `uhd_usrp_set_time_now(h, full, frac, mboard)` on mboard 0, converting as below." *Test:* `ur_03_uhd_set_time_now_call_shape`. (3c) delete `set_time_unknown_pps,` from the function list (`design/18:126`).

**UR-6** (3b) — `DeviceAuthority::new(device: Arc<Bundle>, clocks, devices: &[OneDevice])` … "with the binding's device list (`one_device`, one element in this version)"; "the root's epoch must be the one `epoch(devices)` registers for the Provider's own device list (UR-7)".
>   *Test:* adds `ur_06_the_provider_accepts_its_own_authority_s_root` (3c).

**UR-7** (3b, 3c) — replace the first paragraph's sentences "`new` sets the reference sources … `set_time_unknown_pps`)" by:
> `new(device, clocks, devices)` takes one `OneDevice { args, clock_source, time_source }` per device of the `Bundle`, in `args` order; a list of another length is refused. It sets each device's sources in list order, device 0 first, as `set_sources_of(i, clock_source, time_source)` (the clock source first; the Module adds no wait to UHD's own for the lock), then sets the time: of one device whose `time_source` is `internal` at once (`set_time_now(0)`), of every other list at one PPS edge (UR-7a to UR-7e); and registers device 0's master clock as a new Root with rate `master_clock_rate / 1` and its epoch (TM-3): `Arbitrary { set_by: "ezsdr.radio.uhd.set_time_now:<args>" }` when the time was set at once; otherwise `Pps { set_by: "ezsdr.radio.uhd.set_time_next_pps:<args>" }` when the list has two or more devices or the one device's `clock_source` is not `internal`, and `Arbitrary` with that `set_by` when the one device's clock is internal; `<args>` is the elements joined by `;`.

The lock paragraph: `…connecting again usually succeeds (device <i>: <UHD's text>)` (rest unchanged); any other `set_sources_of` error: `UR-7: device <i>: <message>`.
>   *Test:* `ur_07_sources_are_set_in_list_order_device_0_first`, `ur_07_a_device_list_of_the_wrong_length_is_refused`, `ur_07_a_reference_that_does_not_lock_is_named` and the server tests, `ur_07_the_root_s_epoch_is_the_pps_edge_with_external_sources`, `ur_07_the_epoch_of_two_devices_is_pps`, `ur_07_the_time_is_set_at_the_next_pps_with_an_external_source`.

**UR-7a** (new, 3c) — *The preset, the arms, the first edge.*
> Each attempt first sets every device's time to 1000 s with `set_time_now_of(i, F)`, in list order. It polls device 0's `time_last_pps` (reads 1 ms apart on the device's host clock, at most 1100 ms) for a change, the first edge, whose value `p0` must be at least `F`; it issues `set_time_next_pps_of(i, 0)` to every device in list order and reads device 0's latch again, a value other than `p0` voiding the attempt; it then reads each follower's latch `pre[i]`.
>   *Test:* `ur_07a_n1_external_pps_sets_the_time_at_one_edge`, `ur_07a_n1_two_late_arms_then_a_good_one_pass_on_attempt_3`, `ur_07a_an_edge_that_passes_while_the_arms_are_issued_voids_the_attempt`, `a_first_edge_below_the_preset_fails_the_attempt`.

**UR-7b** (new) — *The set edge and the reads.*
> The set edge is the next change of device 0's latch (at most 1100 ms), placed in `(lo, hi]`: from the start of the last poll that saw the old value to the end of the poll that saw the new one; a bracket wider than 100 ms voids the attempt. After 10 ms of host time the Module reads device 0's latch `a`, its `time_now` `ta`, each follower's latch and `time_now`, device 0's `time_now` `tb` and latch `b`; a round that ends more than 950 ms after `lo` voids the attempt and is not judged; a judged round is read again, three rounds in all, while `a ≠ b` or `tb − ta` exceeds 10 ms, and three such rounds void the attempt.
>   *Test:* `an_edge_bracket_wider_than_100_ms_is_void`, `judge_voids_reads_that_end_more_than_950_ms_after_lo`, `judge_reads_again_when_the_bracket_is_crossed_or_wide`, `three_reads_without_a_bracket_are_a_void`, `ur_07a_a_wide_bracket_is_read_again_inside_the_deadline`, `ur_07a_a_stalled_poll_voids_the_attempt_by_the_edge_bracket`, `ur_07a_a_read_that_crosses_the_next_edge_is_void_and_the_next_attempt_passes`.

**UR-7c** (new) — *The judgement.*
> A round passes iff every latch, device 0's included, is 0, device 0's `ta` and `tb` lie in `[0, 1.1 s)`, and each follower's `time_now` lies within 10 ms of `[ta, tb]`; a follower's `time_now` is the evidence that it was reset at the set edge. The reason of a failed attempt is that of the first failing check; when it concerns a follower whose latch equals its `pre[i]`, it is reported as no PPS edge by the check.
>   *Test:* `judge_demands_the_set_time_exactly_on_device_0`, `judge_demands_the_set_time_on_every_follower_and_names_the_lowest_failing`, `judge_windows_device_0_s_time_now`, `judge_bounds_a_follower_s_time_now_by_BOUND_of_the_bracket`, `the_followers_time_now_is_the_reset_evidence_not_its_latch`, `the_diagnostic_names_a_follower_whose_latch_did_not_change`, `ur_07a_a_follower_that_lost_its_pps_cannot_pass_on_an_old_count`, `ur_07a_n2_healthy_passes_at_one_edge_and_both_devices_read_the_same_latch`, `ur_07a_n2_a_late_arm_on_device_1_is_retried_and_passes_on_attempt_2`.

**UR-7d** (new) — *Attempts, refusal, failed calls.*
> A failed or void attempt is repeated, three attempts in all, voids included; after the third `new` is refused with `UR-7: the devices did not take one PPS edge after 3 attempts: <reason of the last attempt>`, the reason being one of:
> - `no PPS edge on device 0 within 1100 ms`
> - `device 0: last_pps <t> at the first edge is below the preset time (the preset did not take effect)`
> - `an edge passed while the arms were issued`
> - `the set edge was only placed within <ms> ms (more than 100 ms)`
> - `the reads ended <ms> ms after the edge's bracket began (950 ms allowed)`
> - `every read crossed an edge or was wider than 10 ms`
> - `device <i>: last_pps <t> is not the set time 0`
> - `device 0: time_now <t> is not within 0 to 1.1 s of the set edge`
> - `device <i>: time_now differs from device 0's by <d> ticks (more than 10 ms)`
> - `device <i>: no PPS edge by the check (its last_pps stayed <t>)`
>
> A device call that fails ends the procedure at once with `UR-7: device <i>: <message>`, and a lost answer marks every device lost; neither is repeated. Ideally a passing first attempt takes 1.01 s to 2.01 s of the host clock in its polls (up to 1 s to the first edge, 1 s to the set edge, 10 ms), the device calls and the Authority's setup after it excluded.
>   *Test:* `ur_07a_n1_without_a_pps_is_refused_after_3_attempts`, `ur_07a_n2_a_late_arm_on_every_attempt_is_refused_naming_device_1`, `ur_07a_n2_no_pps_on_device_1_is_refused_and_a_stale_zero_latch_does_not_pass`, `ur_07a_n2_every_attempt_void_is_refused_after_exactly_3_arms`, `ur_07a_n1_arms_that_apply_a_second_late_are_refused_not_passed`, `ur_07a_a_lost_device_ends_the_procedure_and_marks_every_leaf`, `ur_07a_a_failed_call_is_not_retried`, `judge_names_its_reasons_exactly_and_keeps_the_first`, the server's `ea_07_a_fake_without_a_pps_is_refused_with_the_ur_7_text_and_not_reopened`.

**UR-7e** (new) — *What the check relies on and does not see.*
> The procedure assumes one PPS and one 10 MHz, coherent with each other, reaching every device (a distributor, or a daisy chain from device 0's outputs); the root's `Pps` epoch claims on that assumption that every whole second of the root is a PPS edge. It refuses a device that receives no PPS, an arm that does not apply at the set edge, a follower whose PPS lags device 0's by more than its arm takes to arrive (it takes the arm one edge early) and one whose PPS leads by more than 10 ms; it does not see a follower whose PPS leads by at most 10 ms, one that lags by less than its arm takes to arrive, a PPS not coherent with the 10 MHz, or devices on different 10 MHz references.
>   *Test:* `ur_07e_a_follower_whose_pps_leads_by_5_ms_passes_the_stated_limit`, `ur_07e_a_follower_whose_pps_leads_by_more_than_BOUND_is_refused`, `ur_07e_a_follower_whose_pps_lags_by_less_than_its_arm_delivery_passes_the_stated_limit`, `a_follower_that_took_its_arm_one_edge_early_is_refused`.

**UR-30** (3c) — "and `time_check`, always present: `null` when the device's time was set at once, else `{ method: "next_pps", attempts, retried, time_delta_ticks }` — `attempts` the attempts UR-7d made, `retried` the reason of each before the passing one, `time_delta_ticks` the device's `time_now` distance outside device 0's bracket at the check (0 for device 0) —, written into the section when the Authority's record exists (`UhdRadio::from_binding` and the builder that builds the Authority after it), so it is in the Manifest of every Run, however early the Run ended".
>   *Test:* adds `ur_30_the_device_row_records_the_time_check`, `ur_30_the_time_check_survives_a_run_refused_at_prepare`, `ur_30_the_time_check_survives_a_run_refused_before_prepare`; the server's `ea_07_the_uhd_authority_takes_the_binding_s_sources`, `ea_07_a_connect_refused_before_prepare_still_records_the_time_check` and the reopen test.

**UR-33** (3a) — append to the PPS paragraph (`design/18:438`): "`FakeDevice::on_clock(config, host)` builds a fake on the given host clock, so that several share one. `set_time_now(ticks)` makes the count `ticks` at once, cancels a pending arm and latches the edge it passes first. `FakeFault::ArmLate(n)` makes the first `n` calls of `set_time_next_pps` apply one whole second after the edge they would; `FakeFault::NoPps` stops the latch and applies no arm, the call still answering success; `FakeFault::PpsOffset(ns)` puts the device's PPS edges that many nanoseconds after (negative: before) the host clock's whole seconds, for the latch, the arm and the count's changes alike; a fault keyed to an instant counts device time, so a set time of 1000 s makes it due." In `design/18:432` replace "`set_time_zero` resets the count (at the next whole second of its clock when `at_next_pps`)" by "`set_time_now(ticks)` sets the count". The sentence "What a timed stream does across the count's change at the edge is not specified" **stays** (§8.4).
>   *Test:* `fake_on_clock_shares_one_clock_and_a_bundle_accepts_it`, `fake_no_pps_freezes_the_latch_and_never_applies_an_arm`, `fake_arm_late_applies_the_first_n_arms_one_second_late`, `fake_pps_offset_moves_the_latch_and_the_arm_edge`, `fake_set_time_now_sets_the_count_cancels_an_arm_and_latches_the_edge_it_passes`, `fake_a_far_set_time_makes_count_keyed_faults_due`.

**§6 test table** (3c) — rows `design/18:581, 582`: `set_time_zero(true)` → "`set_time_now(F)` then `set_time_next_pps(0)` on every device after `set_sources`"; `set_time_unknown_pps` → `set_time_next_pps` in both places. **§8 U07** (`:798`) unchanged. **U5** (`:534`) not touched. **§2 Evidence** (`:24`) kept; optionally one VERIFIED bullet for `timekeeper_legacy.v`.

**design/16** (3c) — EA-10 (`:69`): "`arbitrary` naming `set_time_unknown_pps` with an internal clock" → "`arbitrary` naming `set_time_next_pps` with an internal clock". EA-16's `next_pps` row (`:110`): "(UR-7: a device whose time and clock sources are both not internal)" → "(UR-7: the epoch is `pps` when several devices are set at one PPS edge, or one device's time and clock sources are both not internal)".

**Stays, with the reason**: `design/01` TM-3's example string and `ezsdr-kernel/tests/time_model.rs:27, 135-139` (an illustrative string for the epoch kinds, not this Module's rule); `schemas/SCHEMA_CHANGELOG.md:22-28` (history; no entries before the freeze), `schemas/clock_domain.v1.json` (generic; rerun `schema_freeze`, empty diff expected); `python/tests/test_easy_api.py:1528` (a mock reply's literal); `design/05`, `design/09` (history).

**Changes-table rows** (one per sub-step, dated when applied): 3a UR-2, UR-3, UR-33 (the setter, the Bundle's per-device methods, the fake's shared clock, three faults); 3b UR-6, UR-7 (O3); 3c UR-3, UR-6, UR-7, UR-7a…UR-7e, UR-30, §6 rows, EA-10, EA-16 (the Module sets the time at one PPS edge; `set_time_unknown_pps` is not used; the preset; the refusal, `set_by`, `time_check`; decisions O1–O4; UR-33's "not specified" stays because no streamer exists while the Authority sets the time); 3d UR-33. KNOWN_LIMITATIONS: **no entry in 8b-3**; the limits of UR-7e are 8b-4's KL text with the increment check decision.

## 8. For the owner

### O1. The `time_check` row (Manifest)
- **Recommend**: per device, when the time was set at one edge: `{ "method": "next_pps", "attempts": 1, "retried": [], "time_delta_ticks": 0 }`; `null` when the time was set at once. `attempts` is the whole procedure's (equal in every row); `retried` the reasons of the attempts before the passing one, voids included; `time_delta_ticks` the device's `time_now` distance outside device 0's bracket (0 for device 0): the recorded evidence of the reset (F1: nothing about ticks between devices).
- **Dropped from the earlier proposal**: `set_value` and `last_pps`: both are always 0 whenever the row exists (a failed procedure is a refusal, not a row), so they carry no information.
- **Rejected**: omitting `retried`; a non-null row for the at-once case.

### O2. `set_by`
- **Recommend**: `ezsdr.radio.uhd.set_time_next_pps:<args>`, `;`-joined for N ≥ 2. **Rejected**: keeping `set_time_unknown_pps` (untrue); an invented verb.

### O3. Refusal texts
- **Recommend**: the refusal as §3.7 fixed it with the reasons listed in UR-7d (new in v2/v3: the void reasons, `the preset did not take effect`, and the diagnostic `device <i>: no PPS edge by the check (its last_pps stayed <t>)`). The lock failure keeps its text and gains `(device <i>: <UHD's text>)`; other source errors `UR-7: device <i>: <message>`.
- **Rejected**: the device before `to its` (breaks three pins and KL-1); all attempts' reasons; N = 1 source errors unnamed.

### O4. UR-7's "up to 2 s" replacement
- **Recommend**: UR-7d's sentence ("ideally 1.01 s to 2.01 s of polling, device calls and setup excluded"), nothing about the refusal's duration. **Rejected**: a stated worst case.

### For the orchestrator (decided on the plan's recommendation)
- **O5** `EZSDR_UHD_ARGS1`, read in `hardware.rs` only. **O6** `epoch` for N ≥ 2 always `Pps`; `;` join.
- **P8** the record lives in the Bundle and is rendered into `instance.sections` by `render_time_check` (§4.2). Alternative (a Kernel hook before `prepare`) is **not planned**; the Module-only path needs the server's one call after `DeviceAuthority::new`.
- Voids count toward the 3; a failed call is not retried; no follower wait; the preset `F = 1000 s`.
- **The setter scaffold** (§1): deviation from "rename in 3a" for the reason given; the orchestrator may instead move the rename to the first commit of 3c.
- **Not decided here**: tightening `BOUND`; item 6, the increment check.
- Rig tests keep real wall time.

### 8.4 Inherited from 8b-2: UR-33's "not specified"
**Stays unspecified.** The Authority sets the time right after the open and before any Run (U5, UR-7): no streamer exists on any device then, and every preset and re-arm of a retry is made with none open. Recorded in the 3c Changes row.

## 9. Audits

### 9.1 Hardware tests and rehearsals whose expectation comes from UR-7 or the PPS rules (searched: `set_time_zero`, `set_time_unknown_pps`, `time_last_pps`, `DeviceAuthority::new`, `Pps {`, `hw_b2`, `pps.rs` over `tests/hardware.rs`, `tests/common/**`, `ezsdr-acceptance`, `uhd_api.rs`, `infra_fixtures`)

| Test / helper | Expectation from | Effect of 8b-3 | Status | Rehearsal |
|---|---|---|---|---|
| `hw_b2_authority` (`hardware.rs:75`) | UR-7/UR-8 for `internal/internal` | `new` signature (3b); `set_time_now(0)` | still right | the lateness tests of `authority.rs` |
| `hw_b2_drift_60s` (`:1226`) | same | same | still right | same |
| `hw_pps_arm_applies_at_the_next_edge` (`:4276`) + `common/pps.rs` | UR-34's arm rule on a bare device; cleanup `set_time_zero(false)` | the setter name (3a) | still right; **never run on hardware**: D1 also exercises the FFI wrappers | `rehearsal_hw_pps_arm_applies_at_the_next_edge` and verdict rehearsals (`fake.rs:12663-12743`) |
| `hardware.rs:326, :745`; `common/d9.rs:288` | `set_time_zero(false)` as a utility | `set_time_now(0)` (3a) | still right | n/a |
| `common/mod.rs:465` Authority builder for every hardware Run | the profile's sources (default `internal/internal`) | 3b; an external `time_source` would take the procedure, untested on hardware until D1/D2 | still right for the default; **cannot tell** for an external source until D1/D2 | D1/D2 rehearsals |
| `common/mod.rs:513` `set_sources_with_pll_retries` | the prefix only | none | still right | `ur_7_retries_only_the_reference_clock_not_locking` |
| `ezsdr-acceptance/tests/parity.rs:477` | `internal/internal` | 3b | still right | itself |
| `probe_device.rs:555`, `infra_fixtures/mod.rs:186`, `measurement/multichannel.rs:221, 405` | forwarding doubles | `set_time_now` (3a); `multichannel.rs` is DEFINES | still right | n/a |
| `uhd_api.rs:213-248` | the PPS prototypes against the header | gains `uhd_usrp_set_time_now` (3a) | still right | n/a |
| tests that now pay a PPS edge: `fake.rs:361` (2), `:463`, `:485` (3), `protocol.rs:1644` (2) | UR-6/UR-7 | +≈ 16 s wall | still right after the 3c re-pins | n/a |
| `sync_check.c` `set_time` (nonce, follower wait) | the UHD-level probe | none | still right as a probe | n/a |

### 9.2 `DeviceAuthority::new` callers and how each changes in 3b

| Site | 3b |
|---|---|
| `ezsdr-server/src/catalogue.rs:152` | keep the `OneDevice`, pass `std::slice::from_ref(&one)`; `open(&one.args)`; (3c) after `Ok(time)` call `radio.render_time_check()` |
| `provider/mod.rs:983` (`rig`) | `&[OneDevice::new("type=fake-rig", "internal", "internal")]` |
| `provider/mod.rs:285` (the epoch) | `epoch(std::slice::from_ref(&one))` |
| `authority.rs:616, 733, 780, 794, 808, 827` | `OneDevice::new("test", "internal", time_source)` / `OneDevice::internal("test")` |
| `tests/fake.rs:374, 485, 551, 552, 1121, 1413, 1554, 4890, 4903, 4927` (10) | `OneDevice::new(ARGS, …)` / `internal(…)`; `:485` passes its pair |
| `tests/common/mod.rs:465` | `&[OneDevice { args: authority_args.clone(), ..one.clone() }]` |
| `tests/hardware.rs:77, 1229` | `&[OneDevice::internal(&args())]` (DEFINES) |
| `ezsdr-acceptance/tests/parity.rs:477` | `&[OneDevice::internal("type=fake")]` |

### 9.3 Existing tests that build an Authority with `time_source != internal`, and count-keyed faults

The preset puts a fake's count at `F = 1000 s` for the length of the procedure, so every fault keyed to device time (`Lost(at)`, `StepBack(at)`, `Unlocked(at)`, `SlowTimeRead(at)`, `Unreachable(at)`, `TimeReadFailsFor`, `RefLockedFails(at)`, `Overflow(at)` …) is due during it. Search (`grep -rn '"time_source"\|authority(.*"external"\|DeviceAuthority::new(.*"external"' crates`, then the helpers' callers):

| Test | Time source | Fake config | Count-keyed fault? | Resolution |
|---|---|---|---|---|
| `ur_06_the_provider_refuses_another_root` (`fake.rs:361-366`) | `external` in two of three pairs | `FakeConfig::default()` | none | by evidence: no fault; nothing to change |
| `ur_07_the_time_is_set_at_the_next_pps_with_an_external_source` (`fake.rs:463-468`) | `external` | `FakeConfig::default()` | none | same |
| `ur_07_the_root_s_epoch_is_the_pps_edge_with_external_sources` (`fake.rs:472-487`) | `external` ×3, `gpsdo` | `FakeConfig::default()` | none | same |
| `ea_07_the_uhd_authority_takes_the_binding_s_sources` (`protocol.rs:1639-1655`) | `external` | `FakeConfig { clock: Manual, ..default }` | none | same |

Every other Authority-building test uses `time_source internal` (`set_time_now(0)`: no preset, the fault clock unchanged), including all the tests that carry count-keyed faults (`idle_on_external` with `Unlocked(2200 ms)` and `LostOnCall("ref_locked", 1)`, `arm_rig(…, "external", faults)`, the loss/overflow/step-back tests): they set `clock_source external` only (`fake.rs:1923-1926, 2724-2760, 3857-3873, 11226`; `provider/mod.rs:1335, 1357`). `ur_30_the_device_section_is_a_list_of_per_device_rows` (`fake.rs:2771`, `("external", "gpsdo")`) builds a Provider without an Authority. The new tests use ordinal or non-count faults only (`ArmLate`, `NoPps`, `PpsOffset`, `LostOnCall`, knobs); R2's `drift_ppm` is not a fault. A10 pins the semantics, so a future test combining an external time source with a count-keyed fault is visibly affected rather than silently changed; no fault's meaning is weakened.

## 10. Process notes for phase B

- One agent edits the tree at a time; the 3a setter rewrite and §9.2 callers are bulk edits the compiler checks.
- In-crate tests and `fake.rs` run locally or through `rdev.py`; `--features uhd` items (A11, the declaration removal) only on a sim host. Driven rig tests are exact; C4, C6, C7, C7b, C7c, C8 assert nothing that depends on `attempts == 1` (their threads are not driven); C5 asserts a refusal that holds whatever the clock did.
- `cargo fmt --all`; every row anchors exactly once (`rules.py`); `rules.py --base <step start>`; `governance.rs` (time scan, GZ-8) before reporting; the audit of §9 filled by the implementer with `still right / fixed / cannot tell`.
- Full mutation lists at each sub-step commit through `remote_mutate.py` only; no version bump, no `SCHEMA_CHANGELOG` entry; kill by PID only; temp files on `/tmp`.
- D1 and D2 run at a later bench; nothing in 8b-3 transmits.

## 11. Open questions

1. **X300's FPGA module** (INFERRED): `timekeeper_legacy.v`; the preset's cancel of a pending arm, "a second arm replaces the first" and "the latch at the arm's edge is the armed time" rest on it (S3/S4c VERIFIED for non-zero values). If the cancel does not hold, V14's check fails the attempt once and the next attempt's preset follows a fired arm: self-healing, three attempts.
2. **The follower wait is gone** and **the preset is new on hardware**: the refusal of a follower with no PPS rests on its `time_now` ≥ F (INFERRED until D1); an owner-run negative control (the follower's PPS disconnected, through the Module's path) would close it. Not a hardware test (no source-out call in the trait).
3. **Value 0, the preset by `set_time_now`, and N = 1 with an unlocked clock** (INFERRED): D1 and D2 are the first runs of the Module's FFI wrappers.
4. **`BOUND` at 10 ms** (P10): a follower leading by ≤ 10 ms, or lagging by less than its arm's delivery, passes (R18a, R18c). The tightening question is separate; the constant and V4, V5, R18b change together.
5. **Wall cost**: in-crate rig tests ≈ 85 s (parallel, longest ≈ 8 s) plus C-tests ≈ 24 s and ≈ 16 s in existing tests; refusals are R4, R7, R8, R14, R17, R18b, R19, R20 (≈ 7 s each); sharing a rig between R7 and R14 would trim them.
6. **`poll_budget`** (3000 for one attempt, 7000 for three) assumes ≈ 2 × 1100 polls per attempt; revisit if `EDGE_WAIT` or `POLL` change. A mutant that spins or loops fails by a panic inside `new`.
7. **R20 uses the in-crate `FakeDevice::set_time`** (a count set to −2 s) to build the coincidence; it lives in `src/set_time.rs`' unit tests, outside the `tests/` time scan.
8. **The setter scaffold** costs a temporary trait method (default body; two implementations, one forward) between 3a and 3c.
9. **Hardware age oracle margin** (5 ms for the PPS period against the host clock) is INFERRED; D3's rows pin it on both sides.
