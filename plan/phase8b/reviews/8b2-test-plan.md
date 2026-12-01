# 8b-2 test plan (phase A) — N = 1 through a `Bundle` — v2

Base: `origin/main` a78e68e4 (line numbers are that commit; an extracted copy was read, no tree touched).
Design: `plan/phase8b/01-device-bundle.md` §1, §3.1, §3.2, §3.4, §3.7, §3.9, §3.10, §13; decisions D-1…D-6, F1…F3; answers `plan-decisions.md`; Sol's review `sol.md`.
Risk: risky (FFI ownership, fake/hardware boundary, binding format, Manifest shape). Lands after the 2026-11-30 bench.

## Changes from v1 (all of Sol's findings adopted)

| # | Sol finding | Change in v2 |
|---|---|---|
| 1 | sub-steps not green: `describe` list vs object, B2 expects the 2c row | `Bundle::describe()` is a list and has its own aggregate expectation in A12; through 2b `from_binding` writes the section from `Bundle::describe_of(0)`, the leaf's object, so the Manifest is unchanged until 2c; B2 asserts the literal argument the opener received (§3.1 A12, §4.1 B2, §6.1 C1) |
| 2 | A9 misses the getter lock and the error-text window | A9 checks `control` ownership inside the getter stub, the setter stub and the `uhd_usrp_last_error` stub; A8 adds an `UHD_ERROR_IO` row that must keep `lost: true`; P-A6 killed by the getter check |
| 3 | hardware PPS verdict accepts a broken setter; declaration unchecked | A10 syncs to an observed edge, arms a distinctive fractional value, asserts before-edge and exact next-edge values; A11 mirrors it; new A18 compares the two Rust `extern` declarations with the installed `usrp.h` in the UHD gate (replaces the "diff header against header" idea) |
| 4 | fake PPS test passes on the wrong clock; reset claim unpinned | A3 resets the device count off-edge so a setter on device-count seconds fails; P-A4 has that killer; the streamer-reset claim is dropped (stated as not specified in 8b-2) |
| 5 | shared last-lost slot pairs the wrong index | no shared slot: `DeviceError` carries `device: Option<usize>`, stamped by the `Bundle` on every error it returns; `device_lost` takes the index explicitly; A15 and C4b run the interleaving through publication |
| 6 | server-path refusals missed | B6 runs `[]`, `[1]`, `["a","b"]` through the counting opener; a pre-open cardinality check is added; B5 no longer relies on `catalogue.rs:100` |
| 7 | UR-2 promises an error 8b-2 cannot establish; UR-29 contradicts C4 | UR-2 is limited to arming and reading; UR-29 names the device whenever the loss carries one, `unknown` otherwise (panic) |
| m | witnesses, spec text, audit | distinct-fidelity leaves (A13), RX and TX routing (A14), C3 with only instance channel 1, C1 asserts source values and `describe()` fields; full replacement text for UR-2/3/4/5/6/29/30/33 and EA-7 with indented `*Test:*` lines (§3.3, §4.3, §6.3); audit corrected (§7) |

## 0. Decisions in this plan, answers, open questions

Answered by the coordinator (plan-decisions.md): **Q1 yes**, a two-leaf `Bundle` unit test (no open, no `from_binding`) is in 8b-2a. Q2–Q4 and the `rx_segment.channels` list are tentative, pending the owner.

Decided here, on the plan's recommendation:

- **Bundle shape.** `Bundle` holds `Vec<Arc<dyn Device>>`; leaves stay `dyn Device`, so every `impl Device` wrapper stays a leaf (§3.10). `Bundle::one(Arc<dyn Device>) -> Arc<Bundle>` is the constructor the ~90 `from_binding`, `DeviceAuthority::new` and `Core` call sites use (mechanical, 2a); `Bundle::new(Vec<..>) -> Result<Bundle, String>` (channel map given) is crate-visible and used by Bundle tests only. The signatures become `from_binding(binding, device: Arc<Bundle>)`, `DeviceAuthority::new(device: Arc<Bundle>, …)`; the server's `open_device` closure still returns `Arc<dyn Device>` per element and the server wraps it with `Bundle::one`. Stream ids: the `Bundle` keeps a table from its stream id to (handle, leaf stream id); for one handle it is the identity, so a leaf's id is the Bundle's id.
- **Error carries the device.** `DeviceError` (a leaf type; the trait signatures do not change) gains `device: Option<usize>`: leaves leave `None`, the `Bundle` stamps `Some(handle)` on every `Err` it returns and in every `RxRecv::Failed`. The 41 struct-literal constructions (all in `ezsdr-radio-uhd`; none outside it) gain `device: None` mechanically; `DeviceError::failed` keeps its signature. Existing `assert_eq!` on `DeviceError` (`test_support.rs:1234,1242`) compare a leaf spy's own answers and are unaffected. `Core::device_lost(device: Option<usize>, message: &str)` takes the index explicitly, so a new caller must decide at compile time; there is no `last_lost` slot.
- **Fake faults land in 8b-3.** 8b-2 adds only the two methods on the fake. Nothing in 8b-2 calls them in production; they are tested at device level, and the plan accepts that dead-until-8b-3 state because the brief asks for the methods here.
- **`set_time_zero(true)` on the fake is unchanged** (8b-3 replaces its caller). The new methods use the shared `HostClock`'s whole seconds; two PPS axes live in one fake for 8b-2 only, and the fake's doc says so.
- **Name carrier.** `DEVICE_LOST` payload stays `{ "message": … }`; the name goes in the message and in the `device_lost` timing row. `ClockLostPayload` (Vocabulary) is unchanged; `CLOCK_LOST` naming goes in a new bounded `timing` row `clock_lost` (none exists today: `control.rs:645-674` emits the event only).
- **Schemas.** `grep -rln 'rx_segment\|"device"' schemas/` (on main) hits only `schemas/radio/measurement.v1.json:554` (the measurement record's own `device`) and `schemas/authority_descriptor.v1.json:67` (a `const`): neither is the Manifest section, whose `ModuleSection.content` is free JSON (RS-39); selector values are `Value`, which holds a list. No schema file changes; the implementer reruns the regeneration and states the diff is empty.
- **Old Manifests (invariant 39).** No reader of the `device` section or of `rx_segment.channels` exists in the tree: `grep -rn "sections\|\"device\"\|rx_segment" python/ezsdr` returns nothing (on main); `python/tests/test_easy_api.py:800-801` reads the mock radio's section; acceptance and server tests read `ezsdr.radio.uhd.timing` rows by `what` only (`parity.rs:771,1456,2645…`, `protocol.rs:1644,1668`). Section content is Module-defined (RS-39) and carries no Kernel schema version, so no Kernel document is reinterpreted: nothing is migrated or refused. The statement goes in the UR-30 Changes row. INFERRED that no out-of-tree reader exists; the owner's bench analysis scripts are the one place to ask.

Open questions for the report:

- **Q2 (owner, Manifest).** D-5's `time check` field at N = 1 before 8b-3: tentative `time_check: null` (key present, meaning "not checked"); alternative, omit the key until 8b-3.
- **Q3 (owner, Manifest).** `set_by` of the clock epoch for a list `args`: tentative, unchanged text for a one-entry list (`ezsdr.radio.uhd.<call>:<element>`).
- **Q4 (owner, refusal texts).** Two bindings keep "EA-7: one USRP per Run in this server (Phase 7)" (`catalogue.rs:100`, `protocol.rs:1733`); a binding whose `args` lists two devices gets a new text (B6); the string-form and element-source texts are new (B1, B3). The owner sees all of them.
- **Q6 (owner, Manifest consumers).** `rx_segment.channels` becomes a list; the bench's own copies of `rx_segment` rows (`hardware.rs:2068,2112,2285`) change shape in their output files. Ask the owner whether an outside analysis script reads the count.
- **Q7 (orchestrator).** The hardware PPS verdict (A10) assumes X3xx honours a fractional `set_time_next_pps` value (INFERRED, §2). If the bench shows it does not, A10 records the observed value as INFO and the owner decides the verdict's wording; the fake's value is unaffected.

## 1. Sub-step split (each leaves the tree green)

| Step | Content | Visible change |
|---|---|---|
| 8b-2a | trait gains the two methods (default bodies); `UhdDevice` over the C API (+ ffi_tests shims, header check A18); `FakeDevice` implements both; `Bundle` (Vec of leaves, m2 aggregates, per-device methods, error stamping); `DeviceError.device`; `Core::device_lost(Option<usize>, …)` (every caller passes the stamped index or `None`; message text still unchanged); `from_binding`/`DeviceAuthority`/`Core` take `Arc<Bundle>`; rigs use `Bundle::one`; the section is still written from `describe_of(0)` | none |
| 8b-2b | `args` list form; pre-open pure checks (shape, element sources, cardinality); every site of §5; `place_measurement.py` | string `args` refused; list form connects |
| 8b-2c | `device` section as rows (`describe()` list); `rx_segment.channels` list; the name in the `DEVICE_LOST` message and the `device_lost` / `clock_lost` rows | Manifest shape and messages |

2a needs no 2b/2c; 2b needs 2a; 2c needs 2a. Spec text for a sub-step is applied with its code (reviewed as the implementing diff, AGENTS §2).

## 2. UHD facts

| Fact | Status | Source |
|---|---|---|
| `uhd_error uhd_usrp_get_time_last_pps(uhd_usrp_handle h, size_t mboard, int64_t *full_secs_out, double *frac_secs_out)` | VERIFIED (v4.10.0.0) | `host/include/uhd/usrp/usrp.h:357-358` |
| `uhd_error uhd_usrp_set_time_next_pps(uhd_usrp_handle h, int64_t full_secs, double frac_secs, size_t mboard)`: `mboard` is last here, second in the getter | VERIFIED | `usrp.h:371-372` |
| Both wrap `multi_usrp` under `UHD_SAFE_C_SAVE_ERROR`: an exception becomes an error code, text via `uhd_usrp_last_error` | VERIFIED | `host/lib/usrp/usrp_c.cpp:368-375`, `:384-389` |
| `get_time_last_pps(mboard)` reads timekeeper 0's last PPS; `set_time_next_pps(time, mboard)` loops the mboard's timekeepers | VERIFIED | `multi_usrp_rfnoc.cpp:887-890`, `:900-907`, `:2709-2712` |
| With no incoming PPS edge, arming `set_time_next_pps` can return success while the time never changes (so 8b-2 promises no error from it) | VERIFIED upstream (Sol's reading) | `multi_usrp_rfnoc.cpp:831-854` |
| The installed bench-image header has these two prototypes | not yet checked; closed by A18 in the UHD gate (the check reads the installed `usrp.h`) | n/a |
| X3xx honours a fractional-second value in `set_time_next_pps` | INFERRED (UHD's C API takes `(full, frac)`; the bench A10 settles it, Q7) | n/a |
| `time_last_pps` advances by whole seconds of the device count under an internal PPS | INFERRED; A10 checks it | n/a |

The pattern is `time_now`: `lock(&self.control)`, `check_usrp(call, code, false)`, `from_time_spec`/`to_time_spec` (`uhd.rs`, `check_with` at `:266-275`). `streaming = false`, so a RUNTIME error is not lost; `UHD_ERROR_IO`, `USB`, `OS` are lost (`check_with`), as for `time_now`.

## 3. Sub-step 8b-2a

### 3.1 Sequences

Default-suite unless marked. "Manual" = FakeDevice on a manual `HostClock`, no timing dependence.

| # | Test | Rig | Assertion | Observation | Wrong behaviour that fails it | Timing |
|---|---|---|---|---|---|---|
| A1 | `ur_02_the_two_pps_methods_default_to_not_on_this_device` (device.rs) | a minimal `impl Device` with required methods only | both return `DeviceError{lost:false, device:None}` containing "not on this device" | the `Result` | default `Ok`, or `lost:true` (would end the radio) | none |
| A2 | `fake_time_last_pps_is_the_count_at_the_last_whole_host_second` | FakeDevice, manual clock to 0.4 s, 1.0 s, 2.7 s; then `set_time` (count change) at 2.9 s and a read at 2.95 s | reads 0, 1 s, 2 s of ticks; after the count change at 2.9 s the read at 2.95 s is still the latched value of edge 2 (the fake latches each passed edge before any count change) | return value | returns `time_now`; rounds the wrong way; re-derives from the changed count (a read after a count change shifts) | none |
| A3 | `fake_set_time_next_pps_applies_at_the_host_edge_not_the_device_count_edge` | manual clock; `set_time_zero(false)` at host 0.4 s (device count now 0, so its own whole second falls at host 1.4 s); `set_time_next_pps(T)` at host 0.7 s, `T = 12 s + 0.25 s` in ticks | at host 0.99 s `time_now` is the old count (0.59 s of ticks); at host 1.0 s it is `T`; at 1.2 s it is `T + 0.2 s`; `time_last_pps` at 1.2 s is `T` | `time_now`, `time_last_pps` | applies at host 1.4 s (setter on the device count: P-A4); applies at once; applies at 2.0 s | none (manual) |
| A4 | `fake_set_time_next_pps_returns_without_waiting` | manual clock | the call returns with the manual clock unchanged | clock reading | waits as `set_time_zero(true)` does (would hang a manual clock) | none |
| A5 | `fake_set_time_next_pps_twice_before_the_edge_keeps_the_later` | manual | the later value applies at the edge | `time_now` | the first value applies | none |
| A6 | `ur_03_uhd_time_last_pps_call_shape` (`uhd.rs` `ffi_tests`, feature `uhd`, docker) | stub `uhd_usrp_get_time_last_pps(h, mboard, full*, frac*)` records its arguments and writes `(3, 0.5)`; `mcr` 200 MHz | the stub saw `mboard == 0`; the result is `3 · mcr + mcr/2` | recorded args; return | wrong rate; wrong `mboard` | none |
| A7 | `ur_03_uhd_set_time_next_pps_call_shape` (ffi_tests) | stub `uhd_usrp_set_time_next_pps(h, full, frac, mboard)`; ticks = `3 s + 0.25 s` | the stub saw `full == 3`, `frac == 0.25`, `mboard == 0` | recorded args | `full` passed as `mboard` (full = 3 makes it visible); fractional part dropped | none. The stub and the Rust declaration agree by construction, so the declaration's order is checked by A18, not here |
| A8 | `ur_03_uhd_pps_calls_report_the_handles_error_text_and_keep_lost` (ffi_tests) | stubs return `UHD_ERROR_RUNTIME`, `UHD_ERROR_EXCEPT` and `UHD_ERROR_IO`; the `uhd_usrp_last_error` stub gives a text | RUNTIME and EXCEPT: `Err{lost:false}`; IO: `Err{lost:true}`; each message holds the call name and the stub's text | error | text lost; RUNTIME or EXCEPT treated as lost; IO downgraded | none |
| A9 | `uhd_pps_calls_hold_the_control_mutex_through_the_error_read` (ffi_tests; the pattern of `uhd_stream_close_and_open_compete_under_the_control_mutex`, not `pair()`) | a static pointer to the dummy `UhdDevice`; the getter stub, the setter stub and the `uhd_usrp_last_error` stub each do `device.control.try_lock().is_err()` and record it; the stubs return an error so the last-error stub runs | all three recorded "held" for both calls; a second thread blocked on `control` runs only after the first call returns | recorded booleans; order | the getter without the lock (P-A6); the lock released after the C return and before the error read (the text could be another call's) | barrier, no sleeps; 20 runs (threads) |
| A10 | `hw_pps_arm_applies_at_the_next_edge` (`#[ignore]`, hardware.rs) | real X3xx, internal sources. Helper `pps_verdict(dev: &dyn Device, now: impl Fn() -> Instant, sleep: impl Fn(Duration))`: poll `time_last_pps` (≤ 3 s) until it changes (an observed edge `E`); at `E + 0.3 s` `set_time_next_pps(T)` with `T = 40 s + 0.25 s` in ticks; at `E + 0.6 s` read; at `E + 1.4 s` read | at `E + 0.6 s` `time_last_pps` is the pre-arm edge's value; at `E + 1.4 s` it equals `T` exactly and `time_now ∈ [T, T + 0.5 s]` | the three reads | a setter that arms nothing or arms at the wrong edge; zero or a small whole value passes (so `T` is distinctive); two reads straddling two edges (the arm is placed between observed edges) | wall clock; bench only; ±0.2 s tolerance |
| A11 | `rehearsal_hw_pps_arm_applies_at_the_next_edge` (default suite) | the same helper on a FakeDevice, manual clock stepping to `E+0.3, 0.6, 1.4 s` | the same assertions, so both sides of the edge | per A10 | rule changed in one and not the other | none (manual) |
| A12 | `bundle_of_one_forwards_every_trait_method_to_handle_0` (table test) | `Bundle::one(spy)` (spy records `(method, args)`); one row per trait method | every method except `describe`: the spy saw exactly one call with the same arguments and the Bundle returned the spy's value unchanged (`Err` content apart from the stamped `device == Some(0)`, `lost` flag included); `describe`: `Bundle::describe()` equals `json!([leaf.describe()])` and `Bundle::describe_of(0)` equals the leaf's object | spy log | a method dropped, doubled, or called with a changed channel/`at`/stream id; the error reshaped; `describe` returned bare | none. A new trait method needs a row by review |
| A13 | `bundle_m2_aggregates` (2 leaves) | `Bundle::new` over two spies: leaf 0 `Fidelity` A, leaf 1 `Fidelity` B (distinct, B weaker), then swapped; `master_clock_rate` equal, then unequal; `host` clocks equal, then different | equal rate returned; unequal: `Err` naming both rates at construction; `fidelity` = the weaker in both orders; `time_now` = handle 0's; `describe()` = list of two in handle order; differing hosts refused at construction; `mark_lost` and `close_streams` reach both | return values; spy logs | `fidelity` of the first only; rate of handle 1; `mark_lost` on handle 0 only (F2: all, kept) | none |
| A14 | `bundle_routes_channel_and_stream_calls_by_handle` (2 leaves) | channel map `[(0,0),(1,0),(1,1)]`; RX and TX: `rx_open`/`rx_start`/`rx_recv`/`rx_stop` and `tx_open`/`tx_send`/`tx_async` on streams of each handle; `front_end`, `apply`, `rates` by instance channel | each call reaches the mapped (handle, local channel); a stream opened on handle 1 sends and receives on handle 1; the Bundle's stream id maps to that leaf's id | spy logs | everything to handle 0; TX routed differently from RX; local channel not translated | none |
| A15 | `bundle_errors_carry_the_failing_handle_through_publication` (2 leaves, Core over `Bundle::new`) | leaf 1's `rx_recv` returns `RxRecv::Failed(lost)`; then leaf 0's `rx_start` returns `Err(lost)`; only then `core.device_lost(first.device, first.message)` for the first error | the first error carries `Some(1)`, the second `Some(0)`; the published message and `device_lost` timing row name device 1 (a shared slot would say 0); one `DEVICE_LOST` only | error values; event and row | a last-lost slot; stamping only `Result::Err` and missing `RxRecv::Failed`; stamping the wrong index | none (sequential, which is the interleaving) |
| A16 | `bundle_of_one_stamps_device_0_on_every_error` | `Bundle::one(spy)` with lost and non-lost errors and `RxRecv::Failed` | every `Err`/`Failed` carries `Some(0)`; `Ok` values untouched | error values | no stamp; stamp only on lost | none |
| A17 | changed: every existing rig (`test_support::core_on`, `rig_on_description_links`, `fake.rs` `from_binding` sites, `x3xx.rs`, `parity.rs`, `rig.rs`) | construct through `Bundle::one` | all existing tests pass, expectations unchanged | suite | any N = 1 behaviour change. VH-8 evidence: the `rm_26_*` timeline-against-UHD tests (`control/differential.rs`, `rx/differential.rs`) and `parity.rs` run through the only path; there is no non-Bundle path left to compare against (M4); mutation P-B1 breaks them | as today |
| A18 | `ur_03_the_declared_pps_functions_match_the_installed_header` (feature `uhd`; runs in the UHD gate's container, fails if the header is missing, never skips) | read the installed `usrp.h`, extract the two prototypes, normalise whitespace and types (`size_t`/`usize`, `int64_t`/`i64`, `double`/`f64`, `uhd_usrp_handle`, pointers); extract the two `extern` lines from `uhd.rs` | argument count, order and types equal for both functions | the two normalised strings | a declaration with `mboard` in the wrong place (A7 cannot see it); a header without the symbols | none |

### 3.2 Mutation rows planned (ids from P1416; anchors are token sequences fixed with `anchor.py` when the code exists)

| Row | Mutates | Killer |
|---|---|---|
| P-A1 | default `time_last_pps` returns `Ok(0)` | A1 |
| P-A2 | `FakeDevice::time_last_pps` returns `time_now()` | A2 |
| P-A3 | `FakeDevice::set_time_next_pps` applies immediately | A3 |
| P-A4 | the fake's edge computed on the device count | A3 |
| P-A5 | `UhdDevice::set_time_next_pps` passes `full` as `mboard` | A7 |
| P-A5b | the Rust `extern` declaration of `uhd_usrp_set_time_next_pps` moves `mboard` | A18 |
| P-A6 | `UhdDevice::time_last_pps` takes no control lock | A9 |
| P-A6b | `UhdDevice::set_time_next_pps` releases the lock before the error read | A9 |
| P-A7 | a PPS call treats RUNTIME as lost | A8 |
| P-A7b | a PPS call downgrades IO to not lost | A8 |
| P-A8 | `Bundle::mark_lost` reaches the first handle only | A13 |
| P-A9 | `Bundle::fidelity` returns the first handle's | A13 |
| P-A10 | a stream call routed to handle 0 (RX); (TX) | A14 |
| P-A11 | the stamp is omitted in `RxRecv::Failed` | A15, A16 |
| P-A11b | a shared last-lost slot instead of the error's index | A15 |
| P-A12 | `Bundle::master_clock_rate` skips the equality check | A13 |
| P-B1 | one forwarded method alters a channel or `at` argument | A12 and `rm_26_*` |

Rows P-A8…P-A12 and P-A11b are killable only by the two-leaf tests (Q1 answered yes).

### 3.3 Spec text for 2a (rule format; each *Test:* line is indented under its rule)

- **UR-2** — add to the method list `fn time_last_pps(&self) -> Result<i64, DeviceError>;` and `fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError>;` and replace `DeviceError { lost: bool, message: String }` by `DeviceError { lost: bool, message: String, device: Option<usize> }`; add the rules:
  > `time_last_pps()` is the device time, in master-clock ticks, latched at the last PPS edge. `set_time_next_pps(ticks)` arms the device time that holds from the next PPS edge; its success promises the arming only. A device with no such call answers both with a `DeviceError` that is not a loss.
  > A `DeviceError`'s `device` is `None` from a leaf; the `Bundle` sets it to the handle's index on every error it returns.
  >   *Test:* `ur_02_the_two_pps_methods_default_to_not_on_this_device`; `bundle_of_one_stamps_device_0_on_every_error`; `bundle_errors_carry_the_failing_handle_through_publication`.
- **UR-3** — add `get_time_last_pps` and `set_time_next_pps` to the `uhd_usrp_{…}` function list, and `time_last_pps`, `set_time_next_pps` to the list of control calls made under the one `UhdDevice` mutex (the error text is read under it); add:
  > The two PPS calls' prototypes are those of the installed `usrp.h` (`uhd_usrp_get_time_last_pps(h, mboard, *full, *frac)`, `uhd_usrp_set_time_next_pps(h, full, frac, mboard)`).
  >   *Test:* `ur_03_uhd_time_last_pps_call_shape`, `ur_03_uhd_set_time_next_pps_call_shape`, `ur_03_uhd_pps_calls_report_the_handles_error_text_and_keep_lost`, `uhd_pps_calls_hold_the_control_mutex_through_the_error_read`, `ur_03_the_declared_pps_functions_match_the_installed_header`.
- **UR-4** — "A runtime calls it once per element of the binding's `args`, wraps the returned objects in one `Bundle`, and the Provider and the Authority built from that binding share it (UR-6)."
  >   *Test:* `ur_04_open_without_the_feature_refuses` (unchanged); A12; B2.
- **UR-5** — replace the signature by `UhdRadio::from_binding(binding: &Binding, device: Arc<Bundle>) -> Result<UhdRadio, ModuleError>`; a one-handle `Bundle` answers the opening checks with its handle's values.
  >   *Test:* `ur_05_from_binding_refusals` (unchanged expectations through `Bundle::one`).
- **UR-6** — replace `DeviceAuthority::new(device, clocks, clock_source, time_source, args)` by `DeviceAuthority::new(device: Arc<Bundle>, clocks, clock_source, time_source, args)`, "with the same `Bundle` as the Provider".
  >   *Test:* `ur_06_the_provider_refuses_another_root` (unchanged).
- **UR-33** — add: "`time_last_pps` is the count at the last whole second of the fake's `HostClock`, latched when a count change passes it; `set_time_next_pps(t)` makes the count `t` at the next whole second of the `HostClock`, and returns without waiting."
  >   *Test:* `fake_time_last_pps_is_the_count_at_the_last_whole_host_second`, `fake_set_time_next_pps_applies_at_the_host_edge_not_the_device_count_edge`, `fake_set_time_next_pps_returns_without_waiting`, `fake_set_time_next_pps_twice_before_the_edge_keeps_the_later`.
  The behaviour of a timed stream across a count change at the edge is not specified here (8b-3 owns it).
- **design/07 RM-28**: not touched (timekeeper index stays 0).
- A Changes-table row for each.

## 4. Sub-step 8b-2b

### 4.1 Sequences

New pure checks, in `ezsdr_radio_uhd` and exported like `record_rows_per_kind`: `args_list(&Selector) -> Result<Vec<String>, String>` (shape: a list of strings; no `clock_source=`/`time_source=` key at a comma boundary) and `args_one(&Selector) -> Result<String, String>` (the list has exactly one element; Provider side too, until 8b-4). The server calls them before the open; `from_binding` calls them first. Server tests use a counting `open_device` closure that records each argument.

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Timing |
|---|---|---|---|---|---|---|
| B1 | `ur_05_a_string_args_is_refused_with_the_list_form` (server, `protocol.rs`) and a `from_binding` twin | `args: "type=fake-rig"` | `Err` text contains `args` and the list form `["type=fake-rig"]`; open count 0 | text; counter | silently wrapped (D-1); refused after the open | none |
| B2 | `ur_05_a_one_entry_list_connects_as_today` | `["type=fake-rig"]`, connect and a short run | the opener received exactly the string `type=fake-rig` once; the run finishes | the opener's recorded argument | the list (or its `Debug` form) passed whole to `open`; the element dropped | none |
| B3 | `ur_05_a_source_key_inside_an_element_is_refused` (table: `clock_source=external`, `time_source=gpsdo`, `type=fake-rig,clock_source=internal`) | server + `from_binding` twin | `Err` naming the key and saying the source belongs to the selector's `clock_source`/`time_source`; open count 0 | text; counter | passed to the device; refused after the open | none |
| B4 | `ur_05_an_element_that_only_contains_the_words_is_not_refused` (`type=fake-rig,name=clock_source_box`) | `from_binding` twin | connects | result | substring instead of key match (rule: `key=` at a comma boundary, exact case) | none |
| B5 | `ea_07_two_bindings_keep_the_one_usrp_per_run_refusal` | two UHD bindings | the existing text, `protocol.rs:1733` unchanged, open count 0 | text | refusal lost by the new checks | none |
| B6 | `ur_05_args_that_name_no_device_or_many_are_refused_before_the_open` (server, through the counting opener) | one UHD binding with `[]`, `[1]`, `[["x"]]`, `["a","b"]` | each refused with a text naming `args` and the list form (the two-entry text says this server drives one device); open count 0; no panic | text; counter | the server indexes `[0]` of an empty list or calls the opener once for two entries; the cardinality check missing (`catalogue.rs:100` counts bindings, so it cannot catch two entries in one binding) | none |
| B7 | changed: the ~13 in-module selectors, `fake.rs` (~70 `"args": ARGS`), `common/mod.rs:66,287,428`, `x3xx.rs:29`, `parity.rs:93`, `rig.rs:220`, `protocol.rs:1397` | edit to the list form | suite green | suite | a site left in string form fails with B1's refusal (completeness check of the inventory) | none |
| B8 | changed: `authority_args` (`common/mod.rs:428`), `DeviceAuthority::new` callers (`hardware.rs:77,1229`, `authority.rs`) | the epoch uses the one element | `set_by` text unchanged (Q3) | epoch rows | the list's `Debug` form in `set_by` | none |
| B9 | `place_measurement.py --self-test` changed | python | writes `selector.args` as `[args]`, reads `real_args` accordingly | tool output | string form written | none |

Through 2b the Manifest section is unchanged (A12/§1): `from_binding` writes the leaf's object from `describe_of(0)`, and B2 does not read the Manifest.

### 4.2 Mutation rows

| Row | Mutates | Killer |
|---|---|---|
| P-B2 | `args_list` accepts a string | B1 |
| P-B3 | the server skips the pre-open checks (`from_binding` only) | B1, B3, B6 (open counter) |
| P-B4 | the source check uses `contains` | B4 |
| P-B5 | the check ignores `time_source` | B3 |
| P-B6 | `from_binding` indexes `[0]` unchecked | B6 (twin) |
| P-B7 | `args_one` accepts two entries | B6 |
| P-B8 | the server passes the list's `Debug` string to the opener | B2 |

Existing rows to retarget (both `mutations.json` searched for `old` on `args`, `device_lost(`, `rates_checked`, `channels.count()`, `Scalar::Str`, `describe`): 2b: **P281** (`mod.rs`, the `allowed` keys chain naming `"args"`). No row mentions `string("args")` or `catalogue.rs`'s `Scalar::Str`. The implementer re-runs the search against its diff.

### 4.3 Spec text

- **UR-5**, selector-table row `args`, replaced by:
  `| args | list of str, exactly one element in this version | — (required) | the UHD device strings, one per device; read by the runtime's `open` (UR-4) and recorded (UR-30); an element holds no `clock_source=` or `time_source=` key |`
  and the paragraph on checks made before the first device call gains:
  > `ezsdr_radio_uhd::args_list` and `args_one` are pure; a runtime that opens the device itself calls them before the open. A string, an empty list, a non-string element, a list of more than one element, and an element with a `clock_source=` or `time_source=` key are refused with a reason that shows the list form; no device is opened.
  >   *Test:* `ur_05_a_string_args_is_refused_with_the_list_form`; `ur_05_a_one_entry_list_connects_as_today`; `ur_05_a_source_key_inside_an_element_is_refused`; `ur_05_an_element_that_only_contains_the_words_is_not_refused`; `ur_05_args_that_name_no_device_or_many_are_refused_before_the_open`.
- **EA-7** (design/16): "For each binding of it the server opens the device named by the selector's `args`" becomes "…opens the one device the single element of the selector's `args` names, after `args_list`/`args_one` accept the list; a second binding is refused as before."
  >   *Test:* `ur_05_a_one_entry_list_connects_as_today`; `ea_07_two_bindings_keep_the_one_usrp_per_run_refusal`; `ur_05_args_that_name_no_device_or_many_are_refused_before_the_open`.
- **UR-6/UR-7**: "`args` in an epoch is the element for a one-entry list."
  >   *Test:* B8 (`ur_07_the_epoch_names_the_element`, the existing epoch tests re-pinned).
- `plan/phase7/bench.md:43,75`: documentation update. The owner's local bench profile files (outside the tree) are named in the landing note.

## 5. Inventory of string-`args` sites

| Site | Change |
|---|---|
| `crates/ezsdr-server/src/catalogue.rs` ~100, ~131 | pre-open checks; read the list; one element to the opener |
| `crates/ezsdr-radio-uhd/src/provider/mod.rs` ~279 (`string("args")`), `allowed` keys, epoch | list parse, `args_list`/`args_one` |
| `provider/mod.rs` in-module tests (~13 selectors) | list form |
| `crates/ezsdr-radio-uhd/tests/fake.rs` (~70 `"args": ARGS`) | list form via the builder |
| `tests/hardware.rs:304` (`:77,:735,:1229` take the element) | `[args()]` (DEFINES path, §7) |
| `tests/common/mod.rs:66,287,428` | list form; `authority_args` yields the element |
| `crates/ezsdr-server/tests/protocol.rs:1397` | list form |
| `crates/ezsdr-acceptance/src/rig.rs:220`, `tests/x3xx.rs:29`, `tests/parity.rs:93` | list form (`src/experiments.rs` has no `args`, grep run) |
| `plan/phase8/tools/ssh-drop-driver.py:65` | list form |
| `plan/phase8/tools/place_measurement.py` (+ self-test) | list form |
| `plan/phase7/bench.md:43,75` | doc |
| `python/ezsdr`, `python/tests`, `python/examples` | none: `grep -n '\bargs\b' python/ezsdr python/tests python/examples` (on main) hits `_client.py:66-70` (server process arguments) and `test_easy_api.py:1484` (a mock call); `test_easy_api.py:1443` holds a `set_by` string that stays (Q3) |
| `bench/**/measurement.json`, `conditions.json` | history, unchanged; `grep -rln "bench/" crates/*/tests crates/*/src` finds no reader |
| the owner's local bench profile files (outside the tree) | the owner updates them; named in the landing note |

## 6. Sub-step 8b-2c

### 6.1 Sequences

| # | Test | Rig | Assertion | Observation | Wrong behaviour | Timing |
|---|---|---|---|---|---|---|
| C1 | `ur_30_the_device_section_is_a_list_of_per_device_rows` | FakeDevice N = 1 run with `clock_source`/`time_source` set to `external`/`external` on a fake that accepts them, and again with the defaults | a one-element array; the row's `sources` equals `{clock_source: "<value set>", time_source: "<value set>"}` in both runs; `args`, `serial`, `subdev_spec`, `rates_checked`, `time_check == null` (Q2) are present; every field of the leaf's `describe()` (`args`, master clock rate, channel counts, `pp_string`, version, `fake`) is preserved in the row | Manifest | still an object; `sources` hard-coded to the defaults; a `describe()` field dropped; a key missing | none |
| C2 | `ur_30_the_rate_check_is_written_into_the_device_row_at_cleanup` | a run with a rate comparison; read the row after cleanup | `rates_checked` present in row 0 and equal to the comparison, as `{rx, tx}` | Manifest | `from_binding` (~`mod.rs:340`) and `write_sections` (~`:523-536`) insert through `as_object_mut()`, which skips silently on an array: the test asserts the key exists | none |
| C3 | `ur_30_rx_segment_channels_lists_instance_channel_indices` | an rx segment containing only instance channel 1 (of a 2-channel layout) | `channels == [1]` | `rx_segment` timing row (`rx.rs` ~480) | `channels.count()` (an integer); a list generated by counting (`[0]`); local instead of instance indices | none |
| C4 | `ur_29_loss_message_names_the_device` for each non-panic site of the table below | one test per site: a FakeDevice fault or spy making that call return `lost` (or, for the two 1 s rules, the manual clock past 1 s); N = 1 | one `DEVICE_LOST`; message begins `device 0: `; the `device_lost` row has `device: 0` | event + row | no name; a site that passes `None` | manual clock |
| C4a | `ur_29_a_panic_names_unknown` | a Provider thread panic (the closure at `mod.rs:447`) | message begins `device unknown: `; row `device: "unknown"` | event + row | `0` hard-coded | none |
| C4b | `ur_29_a_loss_published_late_keeps_its_own_device` (2 leaves, Core over `Bundle::new`) | A15's sequence through `core.device_lost` for the control path (`time_now` lost on leaf 1, then leaf 0's loss found first by another thread's call), asserted on the published event, row and message | the event names the device of the error that was published first and carries one `DEVICE_LOST` | event + row | name from a shared slot (P-A11b/P-C5) | none |
| C6 | `ur_27_clock_lost_has_a_timing_row_naming_the_device` | FakeDevice `ref_locked` goes false (`FakeFault`); `check_device` | one `CLOCK_LOST` event (payload `{reference}` unchanged); one `clock_lost` row `{what, device: 0, at}`; none repeated on later false reads | event + row | row missing; no name; one per poll | manual clock |
| C7 | `ur_30_clock_lost_is_a_bounded_kind` (records.rs budget test) | more `clock_lost` rows than the budget | bounded like `device_lost` | row count | unbounded | none |
| C8 | changed: every test that pins a `device_lost` message or the device section (`provider/mod.rs`, `core.rs`, `fake.rs`, `protocol.rs`) | re-pin | suite green with the new text | n/a | stale assertions | none |
| C9 | the hardware tests that read `rx_segment` (`hardware.rs:2068,2112,2285`) or print DEVICE_LOST (`~204-265`), per §7 | per the audit | each has a FakeDevice rehearsal (C3, C4) with the same boundary | n/a | a rehearsal asserting another shape than the hardware test | none |

The ten `device_lost` call sites (a78e68e4) and where the index comes from:

| Site | Fires on | Index from | At N = 1 |
|---|---|---|---|
| `control.rs:654` | `ref_locked()` returns `lost` | `error.device` | `device 0` |
| `control.rs:665` | `time_now()` returns `lost` | `error.device` | `device 0` |
| `control.rs:670` | time reads failing for 1 s (non-lost errors) | the failing read's `error.device` | `device 0` |
| `rx.rs:614` | 1 s receive silence | `Bundle::stream_device(stream)` | `device 0` |
| `rx.rs:594` | `RxRecv::Failed(lost)` | `error.device` | `device 0` |
| `tx.rs:1383` | `tx_async` returns `lost` | `error.device` | `device 0` |
| `core.rs:1283` | `t3_floor` `time_now` returns `lost` | `error.device` | `device 0` |
| `core.rs:1368` | flush `tx_async` returns `lost` | `error.device` | `device 0` |
| `core.rs:1104` | `publish_loss(&error)` via `device_failed` | `error.device` | `device 0` |
| `mod.rs:447` | Provider thread panic | `None` | `unknown` |

The index is a required argument of `device_lost(device: Option<usize>, message: &str)`; a new production caller must supply one to compile, which a table of ten entries could not enforce. The test-only callers (`differential.rs:185,1173`) pass `Some(0)`.

### 6.2 Mutation rows

| Row | Mutates | Killer |
|---|---|---|
| P-C1 | `device` section built as an object | C1 |
| P-C1b | `sources` hard-coded to the defaults | C1 |
| P-C2 | the `rates_checked` insertion removed from `write_sections` | C2 |
| P-C3 | `rx_segment.channels` = `channels.count()` | C3 |
| P-C3b | `channels` built by counting (`0..n`) | C3 |
| P-C4 | `device_lost` message without the name | C4 |
| P-C5 | the name taken from a constant `0` | C4b, A15 |
| P-C6 | the panic closure passes `Some(0)` | C4a |
| P-C7 | `clock_lost` row without the device | C6 |
| P-C8 | `clock_lost` row on every poll | C6 |
| P-C9 | `clock_lost` kind left unbounded | C7 |

Existing rows to retarget: **P246, P468, N92-1, N51-2A-21** (all `core_.device_lost("a Provider thread panicked")` in `mod.rs`: the signature changes, each `old` is re-anchored), **P331** (`mod.rs`, `device.insert("rates_checked"…)`: the insertion moves into the row), **N67F-29** (`core.rs`, `publish_loss`). P350 (`tx.rs`) and P551 (`device.rs`) matched the search words but sit on unrelated code. No row mentions `channels.count()`.

### 6.3 Spec text

- **UR-29** — in the loss rule, after the list of calls and reads that make a loss, add:
  > The `DEVICE_LOST` message begins `device <i>: ` and the `device_lost` timing row has `device: <i>`, where `i` is the index in `args` of the device whose call returned the loss (`DeviceError::device`), or of the stream's device for a receive silence; a loss with no device, a Provider thread panic, has `unknown` in both. Any device's loss is the radio's loss and every handle is marked lost and kept.
  >   *Test:* `ur_29_loss_message_names_the_device`; `ur_29_a_panic_names_unknown`; `ur_29_a_loss_published_late_keeps_its_own_device`; `bundle_errors_carry_the_failing_handle_through_publication`.
- **UR-27 / UR-30** (`CLOCK_LOST`):
  > A `CLOCK_LOST` event is followed by one `clock_lost` row in `timing` holding `device` and `at`; the event's payload is unchanged; the row's kind is bounded.
  >   *Test:* `ur_27_clock_lost_has_a_timing_row_naming_the_device`; `ur_30_clock_lost_is_a_bounded_kind`.
- **UR-30** (sections) — replace "`device` (`describe()`: `args`, …, `rates_checked` …)" by:
  > `device` is a list, one row per device in `args` order: the fields of that device's `describe()`, then `serial`, `subdev_spec`, `sources` (`clock_source`, `time_source` as set), `rates_checked` (`rx`, `tx`) and `time_check` (`null` until a time check is made). `rx_segment.channels` is the list of the segment's instance channel indices.
  >   *Test:* `ur_30_the_device_section_is_a_list_of_per_device_rows`; `ur_30_the_rate_check_is_written_into_the_device_row_at_cleanup`; `ur_30_rx_segment_channels_lists_instance_channel_indices`.
  Changes row: the shape change; no reader existed; no Kernel schema changes (§0, invariant 39).
- design/16 and design/07: untouched beyond EA-7 (§4.3). Schemas: no file changes; `schema_freeze` rerun green.

## 7. Audit table (AGENTS §9 step 1): hardware tests whose expectation comes from the binding or the Manifest shape

Search the implementer repeats and fills the status column from: `grep -n "selector\|args()\|section(\|\"what\"\|rx_segment\|DEVICE_LOST\|CLOCK_LOST\|\"device\"" crates/ezsdr-radio-uhd/tests/hardware.rs crates/ezsdr-radio-uhd/tests/common crates/ezsdr-acceptance/tests`. Rows known from the reading:

| Test / helper | Expectation from | Effect | Status | FakeDevice rehearsal |
|---|---|---|---|---|
| `hardware.rs:304` profile builder (`"args": args()`) | binding shape | list form | fixed in 2b | `common/mod.rs` builders share it |
| `common/mod.rs:283-307` `bench_profile` (also used by the fake rehearsals) | binding shape | list form | fixed in 2b | itself |
| `hardware.rs:2068,2112,2285`: they inspect `origin` or copy `rx_segment` rows into bench output | Manifest shape | `channels` becomes a list: an **output-format change** of the bench files, not a pass/fail expectation | Q6 to the owner; fixed in 2c | C3 |
| `hardware.rs` ~204-265 DEVICE_LOST prints | message text | gains `device <i>:` | prints only; fixed in 2c | C4 |
| `hardware.rs:77,1229` `DeviceAuthority::new` | constructor | takes `Arc<Bundle>` | fixed in 2a | n/a |
| `hardware.rs:735` `UhdDevice::open` | none | unchanged (a leaf) | still right | n/a |
| `s9bench.rs:562`, `multichannel.rs:797` read `profile["bindings"]["radio"]["selector"][…]` | binding shape | neither file contains `"args"` (grep run), so they do not read it | still right | n/a |
| `tests/common/measurement.rs` `record.selector == binding.selector` (~5024), `measurement.rs:178` | binding shape | the record's `selector.args` becomes a list | fixed in 2b; recheck which measurement records exist after the 2026-11-30 placement (`crates/ezsdr-radio/measurements` does not exist on main today) and whether a placed record holds a string `args` | the comparison test uses the same builder |
| new `hw_pps_arm_applies_at_the_next_edge` (A10) | the PPS rule (a rule-derived hardware verdict) | new | new | A11 (same helper, the edge on both sides) |

Landing: `hardware.rs` is a `place_measurement.py` DEFINES path and every sub-step touches it (2a: A10, and `DeviceAuthority::new` at `:77,:1229`; 2b: `:304`; 2c: the shared rehearsal helpers); 2b also touches `tests/common/measurement.rs` and `place_measurement.py`; `crates/ezsdr-radio/src/lib.rs` and `measurement.rs` are not touched. The whole step lands after the 2026-11-30 records are placed, as three commits on `work/8b2`, rebased onto main after placement.

## 8. KNOWN_LIMITATIONS impact

None at N = 1. The new refusals are format errors with their reasons, not limits met in operation. `grep -n args KNOWN_LIMITATIONS.md` (main) hits one line, KL-2's workaround (line 27, "opening the same `args` again"), which stays true for an element. The N >= 2 texts (design §10) belong to 8b-4.

## 9. Process notes for phase B

- Timing-dependent new tests: A9 (threads, 20 runs) and A10 (bench only). A3, A11, A15, C4b and the others are pure or on a manual clock.
- A18 runs in the UHD gate's container (feature `uhd`, docker); there is no libuhd on the usrp-lnx03 host, so A6–A9 and A18 run on `rdev.py`/sim hosts, not locally.
- `cargo fmt --all` before reporting; `rules.py --base <pre-change commit>` for the spec format (UR-2, 3, 4, 5, 6, 29, 30, 33 are rewritten-format specs: normative text and a `*Test:*` line only, rationale in the Changes row); after formatting every mutation row must still anchor exactly once.
- Rows run only through `remote_mutate.py`; the full lists run once before Sol's code review.
- No version bump, no `SCHEMA_CHANGELOG` entry (AGENTS §6).
- Never kill a process by a name pattern (AGENTS safety core): by PID only.
