# Pre-Freeze Review: Non-Kernel Schemas (20 files)

Reviewed all 20 non-Kernel committed schemas against their generating Rust types, every reader/writer in the workspace, specs `00`, `07`, `08`, `09`, `10`, `11`, `16`, `18`, Issues `#168`–`#178`, and stages `S3`, `S4`, `M1`, `M2` of 36-sim-impairments.md.

Under `OV-12` / `OV-12b` (00-documents-and-crates.md), **narrowing** a schema (adding `minimum`/`maximum`, `minItems`, tightening a string to an enum or pattern, removing a value) and **renaming/retyping** a member are breaking changes after the freeze; and under `OV-12b` / `EA-6`, **any** shape change to `schemas/server/*` forces a new protocol version (`protocol: 3`). Findings are ordered by severity.

---

## Must change before the freeze

### F1. `schemas/radio/time_error_payload.v1.json` — `late_by_ns`
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:972-984, crates/ezsdr-mock-radio/src/lib.rs:1921-1925 & 3422-3428, crates/ezsdr-radio-uhd/src/provider/tx.rs:1530 & 1898, crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:984 & 1296; `RM-11`, `RM-22` (07-radio-model.md); compare Kernel `BurstRecord.late_by` (burst_record.v1.json:134).
- **Scenario:**
  1. `UnclosedBurst` (crates/ezsdr-mock-radio/src/lib.rs:3425) has no lateness, yet must emit `{"cause":"unclosed_burst","outcome":"refused","late_by_ns":0,...}` — an absent value indistinguishable from 0 ns late.
  2. `LateRadiated` with `error_tick == None` (crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:1296) falls back to `0` (`map_or(0, ...)`), again indistinguishable from 0 ns late.
  3. Conversion failures saturate silently to `i64::MAX` (`unwrap_or(i64::MAX)` in `mock-radio/src/lib.rs:1922`, `uhd/tx.rs:1530`, `replay/tx.rs:984`, `control.rs:776`).
  4. `LateAtDevice` / `LateRadiated` divide device root ticks by `self.core.mcr` (`tx.rs:1898`, `replay/tx.rs:1296`), silently truncating on non-divisor MCRs (e.g., B2xx 61.44 MHz, N3xx 122.88/153.6 MHz — Issue `#169`) and mixing two clock domains (`host.monotonic` for `send_asap`/`drop`/`refused`, device clock for `late_at_device`/`late_radiated`) into one untagged bare integer.
- **Class:** 1 (Wrong: fake `0` for absent, silent `i64::MAX` saturation, truncation, missing clock domain) & 3 (says the same thing differently from Kernel's `BurstRecord.late_by: Option<Duration>`).
- **Severity:** Must change before the freeze (replacing `late_by_ns: i64` with `late_by: Option<Duration>` is not additive under `OV-12b`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Replace `late_by_ns: i64` with `#[serde(default, skip_serializing_if = "Option::is_none")] pub late_by: Option<Duration>` (matching `BurstRecord.late_by`: `host.monotonic` on policy decisions, device root on device reports, absent on `UnclosedBurst` / missing `error_tick` / overflow). Breaks existing Rust/Python tests and measurement code reading `payload["late_by_ns"]` (`ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-radio-uhd`, `ezsdr-acceptance`).

### F2. `schemas/radio/command_rejected_payload.v1.json` — `kind`
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:1042-1050; `RM-11`, `RM-22` (07-radio-model.md); crates/ezsdr-radio-uhd/src/provider/tx.rs:1114, 1197, 1900; crates/ezsdr-radio-uhd/src/provider/core.rs:1745; crates/ezsdr-radio-uhd/src/provider/rx.rs:615, 787.
- **Scenario:** The schema and `RM-11` state `kind` is `"The Action's kind tag"` (the closed 7-tag Kernel `Action` set of `RS-48`: `tx_burst`, `set_timer`, `update_parameter`, `command`, `emit`, `stop`, `abort`). In reality, `ezsdr-radio-uhd` emits five internal non-Action strings: `"tx_report"`, `"tx_close"`, `"tx_reopen"`, `"tx_flush"`, and `"start"`. A client in another language switching on `schemas/action.v1.json`'s `kind` values fails on UHD internal operation names, and `kind` is an untyped `string` so the schema cannot catch it.
- **Class:** 1 (Wrong: code contradicts schema/rule), 3 (exposes UHD implementation internals), 4 (untyped string with hidden values).
- **Severity:** Must change before the freeze (narrowing `string` to an enum is not additive under `OV-12b`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Define a shared `snake_case` enum `RejectedActionKind` (or `ActionKind`) covering the 7 closed `Action` kind tags (plus a single `"internal"` / `"device"` variant if non-Action failures stay on `radio.COMMAND_REJECTED`, or map `rx.rs:615,787` to `"command"` and move non-Action failures off `COMMAND_REJECTED`) and use it for `CommandRejectedPayload.kind` (and `RequestRejectedPayload.kind`, F14). Breaks tests asserting `"tx_report"` / `"tx_close"` / `"tx_reopen"` / `"tx_flush"` / `"start"` in `ezsdr-radio-uhd` and updates `CommandRejectedPayload` constructors.

### F3. `schemas/sim/radios.v1.json` — `Stage` (`Other` branch) and `FrontEnd` `model` discriminator
- **Code / rule:** crates/ezsdr-sim/src/radios.rs:106-114, 252-259, crates/ezsdr-sim/src/stage.rs:241-258; `CH-13` (11-simulation-channel.md:145); Stage `S3` of 36-sim-impairments.md.
- **Scenario:** Both `FrontEnd.model` and `Stage`'s second `oneOf` branch (`Other`) constrain `model` only as `{"not": {"const": "gain_table"}, "type": "string"}`. Meanwhile `stage::table` (`stage.rs:250`) already forbids any server-registered id without a dot (`lab.fir`), specifically so built-ins never collide. Under the current schema, `{"model": "fir", "version": "1"}` is valid in both `Stage` and `FrontEnd`; when `S3` adds built-in `fir`, `iq_imbalance`, `dc_offset`, `pa_table`, and `dc_notch` (none of which take `version`), narrowing `not` in `Other` and `FrontEnd` is **not additive** by `OV-12b` (even though `sim.radios` is currently marked provisional, freezing this shape makes every `S3` built-in a breaking schema change).
- **Class:** 2 (Cannot grow for `S3` built-ins) & 1 (accepts dotless `"model": "foo"` that `stage::table` can never register).
- **Severity:** Must change before the freeze.
- **Status:** VERIFIED.
- **Smallest change & breakage:** Replace `"not": {"const": "gain_table"}` in `FrontEnd.model` and `Stage`'s `Other` branch with a regex matching `stage::table`'s rule (`^[^.\x00-\x1f\x7f]+\.[^.\x00-\x1f\x7f]+$` or `^[^\x00-\x1f\x7f.]+\.[^\x00-\x1f\x7f]+$`). Every dotless built-in added in `S3` is then strictly disjoint and purely additive under `OV-12b`. Breaks any test that constructs a schema-only fixture with a dotless `Other` / `FrontEnd` model name (none can pass `stage::table`).

### F4. `schemas/sim/channel.v1.json` — missing numeric bounds on `gain_db`, `delay_ns`, `noise_dbfs_at_0db_gain`
- **Code / rule:** crates/ezsdr-sim/src/channel.rs:30-65, 92-103; `CH-1` (11-simulation-channel.md:45-57).
- **Scenario:** `channel::read` rejects `gain_db` outside `-400..=400`, `delay_ns` above `2^62` (`4611686018427387904`), and `noise_dbfs_at_0db_gain` values outside `-400..=100`. Unlike `phase_deg` (which has `minimum: -360.0, maximum: 360.0`) and `sim/seed.v1.json` (which has `maximum: 9007199254740992`), `channel.v1.json` omits all three bounds, so `{"couplings":[{"tx":"a","tx_channel":0,"rx":"b","rx_channel":0,"gain_db":500,"delay_ns":5000000000000000000}],"noise_dbfs_at_0db_gain":{"b":200}}` validates against the schema and fails at `validate()`.
- **Class:** 1 (Wrong: schema accepts values the code refuses).
- **Severity:** Must change before the freeze (adding `minimum`/`maximum` narrows the schema, which is not additive under `OV-12b`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add `#[schemars(range(min = -400.0, max = 400.0))]` on `Coupling.gain_db`, `maximum: MAX_DELAY_NS` on `Coupling.delay_ns`, and `minimum: -400.0, maximum: 100.0` on `ChannelSpec.noise_dbfs_at_0db_gain`'s value schema in `ezsdr-sim`. Regenerate `channel.v1.json`; breaks no valid document.

### F5. `schemas/sim/fault_entry.v1.json` — missing `maximum` on `at_ns`
- **Code / rule:** crates/ezsdr-sim/src/lib.rs:48-55, 124; `SE-3` (08-simulation.md:23).
- **Scenario:** `ezsdr_sim::faults` refuses `at_ns > 2^62` (`4611686018427387904`), and the description states `0..=2^62`, yet the schema has only `minimum: 0` and no `maximum`. `{"at_ns": 9000000000000000000, "fault": "rx_overflow", "target": "radio"}` passes schema validation and is refused by `SE-3`.
- **Class:** 1 (Wrong: schema accepts values the code refuses).
- **Severity:** Must change before the freeze (adding `maximum` narrows the schema, not additive under `OV-12b`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Set `maximum` to `1_u64 << 62` (`4611686018427387904`) on `FaultEntry.at_ns` (just as `document_schemas()` does for `seed`). Regenerate `fault_entry.v1.json`; breaks no valid document.

### F6. `schemas/sim/radios.v1.json` — `GainTable.points` empty array, `ChannelKey` > `u16`, `GainPoint.frequency_hz` unbounded
- **Code / rule:** crates/ezsdr-sim/src/radios.rs:48, 175-189, 245-250, 367-372, 482, 514; `CH-13` (11-simulation-channel.md:145).
- **Scenario:**
  1. `{"model": "gain_table", "lookup": "nearest", "points": []}` passes `radios.v1.json` (no `minItems: 1`) and is refused by `radios.rs:482`.
  2. `tx: {"70000": {}}` passes `ChannelKey`'s `^(0|[1-9][0-9]*)$` and is refused by `parse_channel_key` (`u16`, `0..=65535`).
  3. `GainPoint.frequency_hz` has no `minimum: 0.0` in schema or code (so negative carrier frequencies `-1e9` pass), and `GainPoint.deg` has no range (while `sim/channel.v1.json`'s `Coupling.phase_deg` bounds `-360..=360`).
- **Class:** 1 (Wrong: schema accepts invalid empty `points` and out-of-range channel keys; accepts negative frequencies) & 3 (inconsistent phase bounds across `sim/`).
- **Severity:** Must change before the freeze (all three are schema narrowings, not additive under `OV-12b`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add `"minItems": 1` on `GainTable.points`, tighten `ChannelKey` regex to `u16` (`^(0|[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])$`), and add `minimum: 0.0` on `GainPoint.frequency_hz` (plus code check in `parse_gain_point`). Breaks only invalid documents (and any test passing negative `frequency_hz` to `gain_table`).

### F7. `schemas/radio/envelope.v1.json` — `TimingEnvelope`, `PerformanceEnvelope`, `ReplayTxTerms`, `ReplayRxTerms` signedness/bounds & required X310-shaped fields
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:765-805, crates/ezsdr-radio/src/x3xx.rs:394-434, crates/ezsdr-radio/src/channels.rs:593-609; `RM-6`, `RM-7`, `RM-20` (07-radio-model.md, #L267-L268); Issues `#169`, `#170`.
- **Scenario:**
  1. **Signedness & missing bounds (Class 1 & 3):** In one file, `PerformanceEnvelope.{rx_bytes_per_s, tx_bytes_per_s, wire_bytes_per_sample}` and all `*_ns` fields in `TimingEnvelope`, `ReplayTxTerms`, `ReplayRxTerms` are `int64` with **no `minimum: 0`** (accepting negative leads, negative throughputs, and `wire_bytes_per_sample: 0` or `-4`), whereas `ReplayTxTerms.tx_upload_bytes_per_s` and `ReplayRxTerms.rx_readout_bytes_per_s` are `uint64` (`minimum: 0`) — and `channels.rs:593-609` panics via `i64::try_from(...).expect(...)` if a `u64` Replay term exceeds `i64::MAX`.
  2. **Absent capabilities look measured (Class 1 & 2):** All 5 `TimingEnvelope` fields and all 3 `PerformanceEnvelope` fields are **required**. A radio without hardware timed commands (HackRF, RTL-SDR, Pluto — `radio.hardware_time: false`), a receive-only radio (`basic_rx`-only X310 already exists today!), or a radio that does not auto-restart on overflow cannot omit `min_timed_command_lead_ns`, `tx_in_flight_ns`, or `overflow_restart_gap_ns`. Writing `0` collides with `ideal`'s measured `0 ns` lead / instant restart (a looser-than-hardware claim).
  3. **Dual links (`#170`) & asymmetric wire formats (Class 2):** `PerformanceEnvelope` forces one scalar `rx_bytes_per_s`, one `tx_bytes_per_s`, and one `wire_bytes_per_sample` for the whole radio. Under `#170` (two 10 GbE links on X310 XG, or N3xx/X4xx multi-link), the throughput check is **per link**; neither the single-link rate nor the 2-link sum is right for `rx_bytes_per_s` when two channels may land on one link.
- **Class:** 1 (Wrong: negative/zero limits accepted; absent capability forced to fake `0`), 2 (Cannot grow cleanly for no-timed-command/RX-only/dual-link radios), 3 (mixed `int64`/`uint64` for identical concepts in one file).
- **Severity:** Must change before the freeze (adding `minimum: 0` / `minimum: 1` is narrowing and not additive under `OV-12b`; making the optional capability fields nullable/optional now avoids shipping fake `0`s in `v1` and needing `v2` for the first non-X310 radio or `#170`).
- **Status:** VERIFIED (signedness/bounds/RX-only X310), INFERRED (HackRF/Pluto/`#170` per-link requirements from `issues.md`).
- **Smallest change & breakage:** Use `u64` (or `i64` with `#[schemars(range(min = 0))]`, and `min = 1` on `wire_bytes_per_sample`, `record_align_samples`) consistently across `TimingEnvelope`, `PerformanceEnvelope`, `ReplayTxTerms`, `ReplayRxTerms` (with `maximum: i64::MAX` where mirrored to `Scalar::Int` capabilities). Make direction-/feature-specific `TimingEnvelope` fields (`min_timed_command_lead_ns`, `overflow_restart_gap_ns`, `rx_start_lead_ns`, `tx_in_flight_ns`) and `PerformanceEnvelope.{rx_bytes_per_s, tx_bytes_per_s}` optional (`Option<u64>`, skipped when `None`, absent = not applicable). Breaks Rust struct literals of `TimingEnvelope`/`PerformanceEnvelope` across `ezsdr-radio`, `ezsdr-mock-radio`, `ezsdr-radio-uhd`, and tests.

### F8. `schemas/radio/rf_envelope.v1.json` — `Band.{lo_hz, hi_hz}` unbounded below 0 & `antenna_ports` shared across RX and TX
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:332-364, 384, 637-695, 706-722; `RM-19`, `RM-33` (07-radio-model.md:240-264).
- **Scenario:**
  1. `Band.lo_hz` and `Band.hi_hz` have no `minimum: 0.0` in schema or code: `{"allowed_bands":[{"lo_hz":-1e9,"hi_hz":-5e8}]}` is accepted by `RfEnvelopeCheck` and silently forbids every real signal (reporting `"allowed is -1 to -0.5 GHz"`).
  2. `antenna_ports` is a single flat list checked identically for RX and TX (`lib.rs:720`). On BasicRX/BasicTX or LFRX/LFTX (where both directions use `["A","B","AB","BA"]`), or UBX/OBX/CBX (where both share `"TX/RX"`), a site safety policy **cannot** allow RX on `"B"` while restricting TX to `"A"`, nor allow TX on `"TX/RX"` while forbidding RX on `"TX/RX"`.
- **Class:** 1 (Wrong: accepts negative RF bands; cannot express per-direction antenna safety policy on shared-name boards).
- **Severity:** Must change before the freeze for `Band` `minimum: 0.0` (narrowing is not additive under `OV-12b`); better before for per-direction `antenna_ports` (adding `{rx, tx}` alternative or `rx_antenna_ports`/`tx_antenna_ports` is additive, though clumsy if left for `v2`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add `#[schemars(range(min = 0.0))]` on `Band.{lo_hz, hi_hz}` and reject `lo_hz < 0.0` in `RfEnvelopeCheck` (and reject non-object JSON arrays in `lib.rs:379` per `OV-10`). Optionally allow `antenna_ports` to be either `[string]` or `{ rx?: [string], tx?: [string] }`. Breaks only negative-band fixtures (none valid).

### F9. `schemas/server/request_frame.v1.json` & `schemas/server/reply_frame.v1.json` — platform-width `usize` (`"format": "uint"`)
- **Code / rule:** crates/ezsdr-server/src/protocol.rs:147, 159, 277, 284, 289, 297, 304, 319; `EA-6` (16-easy-api.md:45), `OV-12b`.
- **Scenario:** Eight event-index/count fields (`WaitFor.from`, `Events.from`, `Submitted.events`, `Advanced.events`, `Waited.index`, `Waited.events`, `Events.next`, `Status.events`) use Rust `usize`, emitting `"format": "uint"` — the **only** occurrences of `"format": "uint"` across all 71 schemas in `schemas/`. On 32-bit targets `usize` is 32-bit, on 64-bit targets 64-bit, and code generators for non-Rust clients cannot tell the wire width. Under `EA-6` / `OV-12b`, fixing this after freeze requires `protocol: 3`.
- **Class:** 1 (Wrong: platform-dependent wire integer width) & 4 (non-standard JSON Schema format).
- **Severity:** Must change before the freeze.
- **Status:** VERIFIED.
- **Smallest change & breakage:** Change all eight `usize` fields in `protocol.rs` to `u64` (`"format": "uint64"`), converting at the `RunHandle` boundary (`usize::try_from`). Wire JSON is unchanged for valid counts; updates Rust callers in `ezsdr-server` and its tests.

### F10. `schemas/server/request_frame.v1.json` — `Request::Connect.initial` (`StreamInit`) cannot grow for new initial keys or non-radio Providers
- **Code / rule:** crates/ezsdr-server/src/protocol.rs:58-77, crates/ezsdr-server/src/initial.rs:42-62; `EA-6`, `EA-10a` (16-easy-api.md:45, #L71-L78), `OV-12b`; Issues `#169`, `#172`, multi-gain-stage devices (HackRF/bladeRF).
- **Scenario:** `StreamInit` has `additionalProperties: false` and hardcodes exactly four radio keys (`sample_rate`, `frequency`, `gain`, `antenna`). Because `Request::Connect` has no generic `InitialRequests` (`Map<Ident, Map<Key, Scalar>>`) escape hatch and **any** shape change to `request_frame.v1.json` bumps the server protocol (`OV-12b`, `EA-6`), a client on `protocol: 2` **cannot** pass initial bandwidth (Pluto/B2xx/bladeRF), a second gain stage (HackRF amp/VGA, bladeRF TXVGA1/TXVGA2), `#172` (if exposed as a key), any `ext.*` key, or any key of a second Provider/Vocabulary at `connect`.
- **Class:** 2 (Cannot grow without breaking `protocol: 2`).
- **Severity:** Must change before the freeze.
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add an optional `#[serde(default)] pub extra: BTreeMap<Key, Scalar>` (or `initial_keys: BTreeMap<Ident, BTreeMap<Key, Scalar>>` on `Request::Connect` / `settings: BTreeMap<Key, Scalar>` on `ResourceInit`) merged into `InitialRequests` (refusing collisions with keys expanded from `rx`/`tx`). Additive now, breaks nothing in `python/ezsdr` or existing tests.

### F11. `schemas/server/reply_frame.v1.json` — `Response::Connected.envelopes` untyped (`additionalProperties: true`)
- **Code / rule:** crates/ezsdr-server/src/protocol.rs:265, crates/ezsdr-server/src/lib.rs:385; `EA-10e` (16-easy-api.md:81), `EA-6`.
- **Scenario:** `ezsdr-server` already depends on `ezsdr-radio`, constructs `ezsdr_radio::RadioEnvelope` via `description.envelope()`, and immediately erases it with `serde_json::to_value(...)` into `BTreeMap<String, serde_json::Value>`. As a result `reply_frame.v1.json:2575` emits `"envelopes": { "additionalProperties": true, "type": "object" }` with no schema for the values (and `String` keys instead of `Ident`). A non-Rust client reading `reply_frame.v1.json` gets no shape for `envelopes` (and tightening `additionalProperties: true` after freeze breaks `protocol: 2`).
- **Class:** 4 (Hard to use: schema throws away known structure) & 1 (accepts arbitrary JSON).
- **Severity:** Must change before the freeze (tightening after freeze requires `protocol: 3` under `OV-12b` / `EA-6`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Change `envelopes` in `Response::Connected` from `BTreeMap<String, serde_json::Value>` to `BTreeMap<Ident, ezsdr_radio::RadioEnvelope>` (and `streams` / `channels` keys from `String` to `Ident`). Wire JSON is byte-identical; updates only `ezsdr-server` Rust construction/tests.

---

## Better before the freeze

### F12. `schemas/radio/start_lead_short_payload.v1.json` — `lead_left_ns` and `min_lead_ns`
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:999-1009, crates/ezsdr-radio/src/timeline.rs:421-424, crates/ezsdr-radio-uhd/src/provider/core.rs:1232, rx.rs:519-525, replay/rx.rs:466; `RM-11`, `RM-22`.
- **Scenario:** `requested` and `configured` are already exact `TimePoint`s in the primary root, yet `lead_left_ns` repeats `requested - configured` via `core.ns(left)` (`ticks * 10^9 / mcr`), which truncates on non-divisor MCRs (e.g., B2xx 61.44 MHz, N3xx 122.88 MHz — `#169`) and drops the clock domain; and neither `lead_left_ns` nor `min_lead_ns` has `minimum: 0` even though `lead_left` guarantees `0 < left < min_lead`.
- **Class:** 1 (Wrong: truncating integer division, missing `minimum: 0`) & 3 (repeats `requested - configured` in lossy form; bare `*_ns` vs Kernel `Duration`).
- **Severity:** Better before (not additive to change field types/bounds after freeze).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Change `lead_left_ns` and `min_lead_ns` to `u64` (minimum 0) or `Duration` (keeping exact root ticks for `lead_left` and `host.monotonic` for `min_lead`). Breaks `StartLeadShortPayload` tests in `ezsdr-radio` and `ezsdr-radio-uhd`.

### F13. `schemas/radio/rx_overflow_payload.v1.json` — required `lost` cannot represent unknown sample loss
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:826-868, 882-892; `RM-11`, `RM-22`, `RM-24`; compare Kernel `Gap.lost: Option<u64>` (`SC-13`, capture_written_payload.v1.json:277).
- **Scenario:** A radio without hardware sample timestamps (HackRF, RTL-SDR, bladeRF without timestamps) detects USB/DMA overruns without knowing how many samples were lost. Kernel's `BlockHeader.lost` and `Gap.lost` are `Option<u64>` for exactly this reason (`SC-13`), but `RxOverflowPayload.lost` is required `uint64` (and `RM-24`'s 9-byte hot-path layout has no sentinel for `None`), forcing either a fake `0` or a `v2` schema for the first non-USRP Provider. (Also `rx_overflow_payload()` forbids emitting `lost == 0` while the schema allows `minimum: 0`.)
- **Class:** 2 (Cannot grow on `v1` for non-timestamped radios; making required optional is additive in `v2` under `OV-12b`, so not a permanent blocker, but forces `v2` on day 1 of HackRF/bladeRF) & 3 (inconsistent with Kernel's `Gap.lost`).
- **Severity:** Better before.
- **Status:** VERIFIED (code & `SC-13`), INFERRED (HackRF/RTL-SDR lack of hardware timestamps).
- **Smallest change & breakage:** Change `RxOverflowPayload.lost` to `Option<u64>` (`skip_serializing_if = "Option::is_none"`, `minimum: 1` when present, matching `rx_overflow_payload()`'s `> 0`) and let `RM-24`'s hot-path form encode `None` (e.g., 1-byte `[cause]` vs 9-byte `[cause, lost_le]`). Breaks Rust readers accessing `payload.lost` directly as `u64`.

### F14. `schemas/sink/request_rejected_payload.v1.json` — untyped `kind: string`
- **Code / rule:** crates/ezsdr-sink/src/lib.rs:75-83, crates/ezsdr-sink-capture/src/lib.rs:712-722; `HD-14` (10-host-data-path.md:94).
- **Scenario:** `ezsdr-sink-capture` accurately emits only the 7 closed Kernel `Action` kind tags (`tx_burst`, `set_timer`, `update_parameter`, `command`, `emit`, `stop`, `abort`), yet `request_rejected_payload.v1.json` declares `kind` as an arbitrary `string`. A client in another language has to read `schemas/action.v1.json` or code to discover the allowed strings (and narrowing `string` to an enum after freeze is not additive under `OV-12b`).
- **Class:** 4 (Hard to use: untyped string for a closed enum).
- **Severity:** Better before (pair with F2).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Type `kind` as an `ActionKind` `snake_case` enum (matching the 7 closed `Action` tags of `RS-48`). Wire JSON is unchanged; updates Rust constructors in `ezsdr-sink` and `ezsdr-sink-capture`.

### F15. `schemas/server/request_frame.v1.json` — `StreamInit` omits units, uses raw `f64`, hides channel-key dual grammar
- **Code / rule:** crates/ezsdr-server/src/protocol.rs:58-86, crates/ezsdr-server/src/initial.rs:146-156 & 239; `EA-10a` (16-easy-api.md:71-78).
- **Scenario:**
  1. `StreamInit` names its fields `sample_rate`, `frequency`, `gain` without units (not even in the schema descriptions), contradicting `RM-27` / `effective` / `sim.radios` (`sample_rate_hz`, `frequency_hz`, `gain_db`).
  2. `frequency`, `gain`, `antenna` map keys are untyped `string` with a hidden dual grammar (`"0"` = canonical ASCII decimal channel number, `"00"` refused, `"loop-rx"` = selector channel name), whereas `channels` uses `ChannelRef` (`uint32 | string`).
  3. `sample_rate`, `frequency`, `gain` use raw `f64` instead of `Finite` (which is already in `request_frame.v1.json`'s `$defs`), and `ChannelRef::Number` is `uint32` while `sim/channel.v1.json`, `sim/radios.v1.json`, and Kernel `ContinuityMap` use `uint16`.
- **Class:** 3 (says the same thing in two ways without units) & 4 (hidden key grammar and missing units).
- **Severity:** Better before (renaming fields or tightening `StreamInit` after freeze requires `protocol: 3`).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Rename to `sample_rate_hz`, `frequency_hz`, `gain_db` (or keep names and add units to descriptions if breaking `python/ezsdr` is unwanted; rename is cleanest before freeze), use `Finite`, and document/constrain the channel key grammar. Renaming updates `python/ezsdr/session.py` (`_stream_inits`) and `ezsdr-server` tests.

### F16. `schemas/server/reply_frame.v1.json` — `Response::Waited`/`Ran`/`SpecRan`/`Finished` write `null` instead of omitting, `Response::Read.size` duplicates `body_bytes`, `Response::Hello` packs versions into untyped strings
- **Code / rule:** crates/ezsdr-server/src/protocol.rs:227-235, 287-349; crates/ezsdr-server/src/lib.rs:463, 476; crates/ezsdr-server/src/transport.rs:155; python/ezsdr/session.py:1491, 1515; `EA-3`, `EA-4`, `EA-13`.
- **Scenario:**
  1. `SpecRan.path` and `Finished.path` descriptions say `"absent when it could not be"`, and `EA-4` writes `waited { index?, event?, ... }`, `ran { entry, manifest?, path? }`, `spec_ran { manifest, path? }`, yet `protocol.rs` omits `#[serde(skip_serializing_if = "Option::is_none")]` on all six fields (unlike `ProtocolError.{supported, termination}` right below them), so the server emits `"path": null`, `"index": null`, `"event": null`, `"manifest": null`.
  2. `Response::Read { size }` (`protocol.rs:325-328`) always repeats `ReplyFrame.body_bytes` identically (`lib.rs:463, 476`, `transport.rs:155`), and `python/ezsdr` never reads `result["size"]`.
  3. `Response::Hello` packs program name and version into one string `"ezsdr-server 0.5.0"` and writes `kernel_api` as `"4.0.0"` even though `Version { major, minor, patch }` and `BuildInfo { program, version }` are already in `reply_frame.v1.json`'s `$defs`.
- **Class:** 1 (Wrong: serializes `null` when spec/schema says absent), 3 (duplicate `Read.size`; version represented as string instead of Kernel `Version`), 4 (client must parse `"ezsdr-server <ver>"` string).
- **Severity:** Better before (changing `Read` or `Hello` after freeze requires `protocol: 3`; adding `skip_serializing_if` does not change schema shape).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add `#[serde(default, skip_serializing_if = "Option::is_none")]` to `Waited.{index, event}`, `Ran.{manifest, path}`, `SpecRan.path`, `Finished.path`; remove `Response::Read.size` (or keep if backward-compat with existing protocol tests matters); optionally structure `Hello.{server, kernel_api}` using `Version`. Updating `Read`/`Hello` touches `ezsdr-server` tests and any client inspecting `Hello`.

### F17. `schemas/sim/fault_entry.v1.json` — models one element instead of the `sim.faults` section
- **Code / rule:** crates/ezsdr-sim/src/lib.rs:240-244; `SE-3`, `SE-12` (08-simulation.md:23, #L44).
- **Scenario:** Every other environment-section schema (`schemas/sim/seed.v1.json`, `schemas/sim/channel.v1.json`, `schemas/sim/radios.v1.json`, `schemas/radio/rf_envelope.v1.json`) validates the section value itself. `schemas/sim/fault_entry.v1.json` validates only one array item; validating `environment["sim.faults"]` against it fails because the section is a JSON array.
- **Class:** 3 (inconsistent with the other four section schemas) & 4 (non-Rust validator cannot validate `sim.faults` directly).
- **Severity:** Better before (replacing/renaming the committed schema file is not additive after freeze).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Either replace `fault_entry.v1.json` with `faults.v1.json` (`Vec<FaultEntry>`, keeping `FaultEntry` in `$defs`) or commit `faults.v1.json` alongside it. Renaming updates `SE-12` and `se_12_schema_freeze`.

### F18. `schemas/sim/radios.v1.json` — misleading `GainPoint` field names (`gain_db` vs `db`, `deg` vs `phase_deg`)
- **Code / rule:** crates/ezsdr-sim/src/radios.rs:175-189; compare `Coupling.{gain_db, phase_deg}` (crates/ezsdr-sim/src/channel.rs:53-62) and `S3` `iq_imbalance`/`pa_table` (36-sim-impairments.md §9).
- **Scenario:** Inside one `GainPoint` object, `gain_db` is the lookup axis (radio gain setting), `db` is the applied gain correction, and `deg` is the applied phase — while `sim/channel.v1.json` and `S3` use `gain_db` and `phase_deg`. A reader without docs cannot tell `gain_db` from `db`.
- **Class:** 3 (names the same concepts in two ways across `sim/`) & 4 (hard to read without docs).
- **Severity:** Better before (renaming fields is not additive under `OV-12b`; `sim.radios` is provisional in v4.0, so doing this before `M1` writes measured profiles avoids churn).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Rename `db` → `delta_gain_db` (or `applied_gain_db`) and `deg` → `phase_deg`. Updates `radios.rs`, `radios.v1.json`, and `ezsdr-sim`/`ezsdr-mock-radio` `gain_table` fixtures.

### F19. `schemas/radio/time_error_payload.v1.json` — `resumes_at` overloaded for unstarted on-time repeat moves
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:982-983, crates/ezsdr-radio-uhd/src/provider/tx.rs:1689, crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:978; `RM-11`, `RM-14` (07-radio-model.md:139, #L176).
- **Scenario:** On `outcome: "late_at_device"`, `resumes_at` means "the repeat was paused after a drop and resumes here." On `outcome: "send_asap"`, an on-time repeat that never started puts its moved start in `resumes_at` (while a normal `send_asap` leaves `resumes_at` absent). One field carries two distinct meanings depending on `outcome` and burst metadata not even present in the payload.
- **Class:** 3 (misleading overloaded field name) & 4 (meaning depends on out-of-band `on_time` mark).
- **Severity:** Better before (renaming or splitting is not additive after freeze).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Rename to `applied` / `new_start` or add `starts_at: Option<TimePoint>` for `send_asap` (populating it for all moved `send_asap` bursts, not only `on_time`), keeping `resumes_at` strictly for post-drop pauses. Updates `tx.rs`, `replay/tx.rs`, `mock-radio`, and `RM-14` tests.

### F20. `schemas/radio/late_command_payload.v1.json` — `applied` populated on a refused Run start
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:989-994, crates/ezsdr-mock-radio/src/lib.rs:4053, crates/ezsdr-radio-uhd/src/provider/mod.rs:862; `MR-11` (09-mock-radio.md:123), `UR-15`.
- **Scenario:** When `start(T0)` is refused because `T0 < sync_end`, both Providers emit `LateCommandPayload { requested: T0, applied: sync_end }` and return `Rejected` — nothing was applied. On late `start_rx` and missed timed RX starts, `applied` is genuinely the start instant.
- **Class:** 1 (says `applied` when the start was refused) & 3 (misleading name).
- **Severity:** Better before (making `applied` optional and adding `earliest: Option<TimePoint>` — or renaming — is cleaner before freeze; low practical impact if left, since `MR-11`/`UR-15` immediately fail the Run).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Keep `applied` optional (`Option<TimePoint>`, absent when refused) and add optional `earliest: Option<TimePoint>` (or document explicitly in `LateCommandPayload` that on a refused start it is the earliest valid instant). Making `applied` optional touches `mock-radio`, `uhd/mod.rs`, and `mr_11`/`ur_15` tests.

---

## Can follow (additive under `OV-12b`)

### F21. `schemas/radio/rf_envelope.v1.json` — Run-wide `max_gain_db` and `tx_enabled` on multi-board / multi-radio / multi-gain-stage setups
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:332-345, 612-624; `RM-19`, `RM-33`; Issue `#169`.
- **Scenario:** `max_gain_db` is one scalar across all TX channels of all radios (unlike `tx_enabled`, which already accepts `[bool]`), so a radio mixing two different daughterboards or gain stages (e.g., UBX + SBX/B2xx, or HackRF VGA + amp) or a two-radio Run cannot cap gains per channel or per radio; `tx_enabled: [true, false]` also applies index 0 to every radio in the Run.
- **Class:** 2 (Cannot express per-channel/per-radio limits in `v1`).
- **Severity:** Can follow — widening `max_gain_db` to `number | [number]` and adding optional per-radio/per-stage maps are **additive** under `OV-12b`.
- **Status:** VERIFIED.
- **Smallest change & breakage:** When needed, widen `max_gain_db` (`number | [number]`) and add an optional per-radio map in `rf_envelope.v2.json`. Breaks nothing in `v1`.

### F22. `schemas/sim/fault_entry.v1.json` — `target` cannot select a receive stream or device on multi-stream / multi-device radios
- **Code / rule:** crates/ezsdr-sim/src/lib.rs:48-55, crates/ezsdr-mock-radio/src/lib.rs:1490-1499; `SE-3`, `SE-4`.
- **Scenario:** On a MockRadio with two receive streams (`rx/s0` and `rx/s1`), `FaultEntry` names only `target: Ident` (the radio fragment); `faulted_rx_stream` always hits the lowest-numbered running stream (`s0`), so `s1` cannot be faulted while `s0` runs, and `device_lost` cannot name device 1 of a 2-device radio.
- **Class:** 2 (Multi-stream/multi-device fault targeting).
- **Severity:** Can follow — adding optional `stream: Option<u32>` / `device: Option<u32>` is **additive** under `OV-12b` (absent keeps today's lowest-numbered-stream rule).
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add optional `stream` / `device` fields in `v2` when multi-stream fault tests need them. Breaks nothing in `v1`.

### F23. `schemas/sim/channel.v1.json` — `noise_dbfs_at_0db_gain` is per-radio, not per-channel
- **Code / rule:** crates/ezsdr-sim/src/channel.rs:36-41; `CH-1`, `CH-5`; 36-sim-impairments.md §13.
- **Scenario:** One noise floor applies to every receive channel of a fragment, so a mixed-board radio (e.g., UBX on `rx0` and BasicRX on `rx1`, or an external LNA on one channel) cannot specify different noise floors per channel.
- **Class:** 2 (Mixed-board per-channel noise).
- **Severity:** Can follow — widening each map value from `number` to `number | { "<channel>": number }` is **additive** under `OV-12b`.
- **Status:** VERIFIED.
- **Smallest change & breakage:** Widen the map value type in `channel.v2.json` when needed. Breaks nothing in `v1`.

### F24. `schemas/radio/clock_lost_payload.v1.json` — no `device`/`timekeeper` member for multi-device bindings
- **Code / rule:** crates/ezsdr-radio/src/lib.rs:964-969, crates/ezsdr-radio-uhd/src/provider/control.rs:1032-1036; `RM-11`, `UR-27`.
- **Scenario:** On a 2-device UHD binding, `control.rs:1034` records `"device": device` in the UHD-private `timing` section, but `radio.CLOCK_LOST` carries only `{"reference": "frequency"}` from the whole radio root `self.core.id`, so a Provider-agnostic reader cannot tell which device lost lock.
- **Class:** 1/2 (Missing multi-device identity in event payload).
- **Severity:** Can follow — adding optional `device: Option<u32>` (and `"time"` to `ClockReference`) is **additive** under `OV-12b`.
- **Status:** VERIFIED.
- **Smallest change & breakage:** Add optional `device` / `timekeeper` field in `clock_lost_payload.v2.json`. Breaks nothing in `v1`.

---

## Which of the 20 files are right

Seven of the 20 files have no pre-freeze shape defect (everything planned fits them or is strictly additive under `OV-12b`):

1. **schemas/radio/alignment_error_payload.v1.json** — `{ lost: u64 }`; matches `UR-19` (`0` is genuinely valid on a gapless read); making `lost` optional later for non-timestamped devices is additive.
2. **schemas/radio/clock_lost_payload.v1.json** — `{ reference: "frequency" }`; `ClockReference` grows additively (`"time"` for PPS), and optional `device` (F24) is additive.
3. **schemas/radio/rx_unread_payload.v1.json** — `{ lost: u64 }`; exact per-channel sample count, matches both Providers (`rx_replay.rs:311`, `replay/rx.rs:1059`).
4. **schemas/radio/tx_underflow_payload.v1.json** — `{ cause: "starved"|"lost"|"device", resumes_at?: TimePoint }`; exact `TimePoint` with clock domain, clean optionality, additive enum.
5. **schemas/radio/start_result_payload.v1.json** — `{ action: ActionId, outcome, at?: TimePoint }`; exact `TimePoint` in primary root, clean optionality, fits `#168` additively (`not_started` or an added `"cancelled"` variant).
6. **schemas/sim/seed.v1.json** — exact `integer` in `0..=9007199254740992` (`2^53`), matching `SE-2` byte for byte (`title`/`description` are non-shape annotations under `OV-12`).
7. **schemas/sink/capture_written_payload.v1.json** — `{ artifact: ArtifactRef, action?: ActionId }`; reuses Kernel `ArtifactRef`, omits `action` cleanly on the output's own capture, unaffected by `#173`/`#176`.

(Note on `BTreeMap<Ident, _>` key patterns in `sim/channel.v1.json`, `sim/radios.v1.json`, and `server/*.v1.json`: omitting JSON Schema `propertyNames` for `Ident` matches all 51 Kernel schemas, so it was not flagged as a non-Kernel defect.)

---

## What I did not check & remaining risks

- **Not checked:** I did not run `cargo test` or any schema-validator tool (read-only review); I did not read `plan/maintenance/reviews/` (per brief); I did not re-audit the 51 Kernel schemas embedded in `$defs` (such as `Manifest`, `ArtifactRef`, `Event`, `LogEntry`, `SampleClockRecord`, `TimePoint`, `Duration`); I did not check SigMF `.sigmf-meta` (`HD-15`), `ezsdr-radio-uhd`/`ezsdr-mock-radio` private Manifest sections (`timing`, `segments`, `bursts`, `stats`), or the binding `selector` JSON shapes (none of which are committed under `schemas/`); and I did not verify hardware-specific constraints of HackRF, bladeRF, Pluto, N3xx, or X4xx against their vendor SDKs (marked `INFERRED` where cited).
- **Main risk:** Server frame schemas (`request_frame.v1.json` and `reply_frame.v1.json`) have no additive version path after freeze (`OV-12b`, `EA-6`), so leaving F9 (`usize`/`"format": "uint"`), F10 (closed `StreamInit` with no generic initial-key path), or F11 (untyped `envelopes`) unfixed guarantees an early `protocol: 3` break; likewise, leaving the missing bounds/narrowings in F1–F8 unfixed guarantees breaking `v2` schemas for `S3`, `#169`, `#170`, and non-USRP radios.
