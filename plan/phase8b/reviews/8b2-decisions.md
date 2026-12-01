# 8b-2 test plan v1 — answers (2026-11-21)

- Q1 (orchestrator): yes — a two-leaf `Bundle` unit test (no open, no `from_binding`) goes into 8b-2a, so routing to the wrong handle and a name fixed at `0` are caught now; its rows stay in 8b-2a.
- Q2–Q4 and the `rx_segment.channels` question are the owner's (Manifest and refusal texts). Tentative, pending the owner: Q2 `time_check: null` until 8b-3 (key present, meaning "not checked"); Q3 keep the clock's `set_by` string unchanged at N = 1; Q4 EA-7's "one USRP per Run" refusal text unchanged until 8b-4; `rx_segment.channels` becomes a list (D-5, debt #5) unless the owner says an outside script depends on the count.
- Process note: the plan writer used `pkill -f` once (against AGENTS: kill by PID only); no other process was affected (the gate and the DeepSeek run of lane 1 continued).

## Owner decisions (2026-11-21, 「全部推奨でok」)
1. `rx_segment.channels` becomes a list of channel numbers (no outside script depends on the count).
2. `clock_source` and `time_source` become per-device lists in 8b-2b, together with `args` (one-element lists at N = 1), so bindings break once.
3. The `device` row's `time_check` is present and `null` until 8b-3; a loss `timing` row's `device` is `null` when unknown, and only the `DEVICE_LOST` message text says "device unknown".
4. Refusal texts: a string `args` → name `args` and show the list form; an element holding `clock_source=`/`time_source=` → name the key and point to the selector's per-device lists; more than one element → "one device for now" until 8b-4; EA-7's "one USRP per Run" text unchanged until 8b-4. Exact texts settled at 8b-2b's review.

## Owner decision (2026-11-21, 「okです」) — 8b-2b refusal texts
The texts in the 2b report stand, with two changes: the length-mismatch text becomes ``UR-5: selector `<key>` has <n> elements but `args` has <m>; one source per device``; the device count is checked before the source lengths (two devices with one source → "one device for now" first). Applied in the 8b-2c run.

---- test plan v2 re-check dispositions

# 8b-2 test plan v2 — re-check dispositions (Terra terra-recheck.md, Opus opus-recheck.md; orchestrator 2026-11-21)

The plan's one re-check. All findings adopted; they amend test-plan.md v2 and bind phase B.

Orchestrator decisions:
- M2 (Opus) / Terra 2 — structural: the six error sites (`control.rs` ~654, ~665; `rx.rs` ~594; `tx.rs` ~1383; `core.rs` ~1283, ~1368) call `core.publish_loss(&error)`, so Core reads `error.device` in one place; only `control.rs` ~670 (passes `error.device`), `rx.rs` ~614 (receive silence: the stream's device) and the panic (`None`) pass an index. No production `device_lost(Some(` call. A15 publishes through `publish_loss(&first)`; P-C5 = "`publish_loss` ignores `error.device`". In 2a A15 asserts the index reaching the publication boundary; the named message/row are asserted in 2c. The design note's "last-lost slot" (§3.4) is superseded by stamping — recorded as an orchestrator decision in the design record at landing.
- M1 (Opus) / Terra 1 — every production `DeviceError` built from another keeps `device` (`DeviceError { message: …, ..e }`; `core.rs` ~1498 first); a C4 row through `ur_29_a_loss_found_by_the_stop_on_open_at_arm_…` (2a: `error.device == Some(0)`; 2c: the message starts `device 0: `); the 2a review checklist carries the `..e` line; UR-2 adds "a Provider that rewrites an error's text keeps its device".
- Q7 closed by UHD 4.10 source (Opus §2, Terra): a fractional `set_time_next_pps` becomes exact ticks; A10 asserts `time_last_pps == T` exactly; the INFO fallback is dropped. An internal PPS under `time_source=internal` stays INFERRED until S0 on 2026-11-27.
- m1 `CLOCK_LOST`: control reads the Bundle's per-handle `ref_locked(i)` (n = 1) and names `i`; the trait's AND goes into A13's aggregate list.
- m2 fake PPS witnesses (stale latch read at 3.1 s; a read at 0.99 s; an arm exactly at a whole second applies at the next edge; `set_time_zero(false)` cancels a pending arm; lost/unreachable → `lost: true`; one helper applies a pending arm).
- m3 refusal rule: split on `,`, split on `=`, trim, exact key match; B3 with whitespace; B4 witness `xclock_source=internal`; B6 uses a map `{"a":"b"}`.
- m4 2b inserts the element string at `mod.rs` ~341; one `Bundle` per open shared by Provider and Authority (`Arc::ptr_eq` in B2); UR-4 "per open"; `*Test:*` lines name real test names.
- m5 FFI rig: new stubs scripted with statics under `TEST_LOCK`; A9's `try_lock` probe behind a flag in the shared last-error stub; P-A5b as a type change (e.g. `mboard: u32`) that A18 catches; A18 reads the header from the include dir of the UHD the build links, checks return types too, fails closed on an unrecognised declaration.
- m6 the ~40 test-only `core.device_lost("…")` callers are updated mechanically.
- m7 singular methods on a two-handle `Bundle` (`serial`, `set_sources`, `set_time_zero`, `set_subdev_spec`, `channels`, `set_thread_priority`, a never-opened stream id): each returns an error in 8b-2 (never a silent handle 0); A14 includes the never-opened stream id.
- m8 A10's bound computed from host time around the read and the observed edge (± 50 ms); the helper ends with `set_time_zero(false)` (cancels a pending arm).
- Terra minors: C4b states which error is published after the other is observed and exercises the two-leaf receive-silence route (`stream_device`); A18 checks return types.

Owner (pending; 2b/2c code waits for them, 2a does not): `clock_source`/`time_source` as one-entry lists in 2b (Opus: break bindings once); Q2 `time_check: null` and the `device_lost` row's `device` as `null` vs `"unknown"`; Q4 the new refusal texts; Q6 outside scripts reading `rx_segment.channels`.
