# Silent behaviour: radio path on real USRPs (ezsdr-radio-uhd, ezsdr-radio, specs 07 and 18)

Read-only; nothing built or run. All "VERIFIED" means traced by reading code, not observed. Ordered most harmful first.
Counts: SILENT 5, GUESS 0, DEAD 0, PAPERED 0.

## 1. SILENT: full-scale clipping changes the signal and a USRP Run records nothing about it

**Claim.** A transmit component outside [-1, 1] is clamped to the sc16 limits with no refusal, event or field. On a USRP there is not even the Mock's counter, on transmit or receive.

**Scenario.**
```python
x = (8000 * np.exp(2j*np.pi*f*t)).astype(np.complex64)   # or an int16 array of codes, or an un-normalised OFDM frame
sdr.tx.repeat(x)          # accepted
y = sdr.rx.capture(100_000)
```
What goes out is a near square wave (or a clipped OFDM). `events()` is empty. On MockRadio the Manifest has `ezsdr.radio.mock.stats.tx_clipped > 0`; on the X310 `ezsdr.radio.uhd.stats` has no such member. A receive overdriven at the ADC likewise gives samples at full scale and no mark (Mock: `rx_clipped`).

**Evidence.**
- Client refuses only non-finite values: `python/ezsdr/session.py:283-293` (`_cf32`); integer arrays are cast as amplitudes (EA-17, `design/16-easy-api.md:195`, "integer arrays keep their meaning").
- Clamp: `crates/ezsdr-hostmem/src/lib.rs:88` (`quantize`), used by `crates/ezsdr-radio-uhd/src/device.rs:47`. `saturates()` (lib.rs:98) has no caller in the UHD Module.
- Mock counts: `crates/ezsdr-mock-radio/src/lib.rs:1160-1180` (`rx_clipped`), `:2719` (`tx_clipped`), MR-36 `design/09-mock-radio.md:240`.
- UHD Manifest stats list has neither: UR-30, `design/18-uhd-radio.md:653`.

**Documented.** The clamp is RM-13 (`design/07-radio-model.md:159`, "this adds no refusal"). Not in KNOWN_LIMITATIONS (KL-16, the Mock/USRP differences, does not mention it); no client docstring. Only the examples guard against it themselves (`python/examples/ofdm_ber.py:63` asserts `< 1`).
**Status.** VERIFIED.
**Smallest correction.** Count saturated components at booking and `|code| >= 32767` on receive into `tx_clipped` / `rx_clipped` in the UHD stats, as the Mock does; and in `_cf32` warn (or raise) when a component is outside [-1, 1]. A raise, if wanted, belongs before the freeze.
**After freeze.** Counters and a warning are additive. Refusing would break callers.

## 2. SILENT: the RF envelope judges the carrier only, so a transmit can occupy frequencies outside `allowed_bands`

**Claim.** `radio.rf_envelope.allowed_bands` is compared with `radio.tx.c<n>.frequency_hz` alone. The stream rate and the waveform's spectrum are not considered.

**Scenario.**
```python
profile["environment"]["radio.rf_envelope"] = {"allowed_bands": [{"lo_hz": 2.400e9, "hi_hz": 2.4835e9}]}
sdr.tx.sample_rate = 20e6; sdr.tx.frequency = 2.4835e9     # admitted at validate, prepare and runtime
sdr.tx.repeat(wideband)                                    # radiates up to about 2.4935 GHz
```
**Evidence.** `crates/ezsdr-radio/src/lib.rs:525-545` (band test on the frequency value); RM-33 `design/07-radio-model.md:380` states exactly this; no grep hit for "bandwidth" in spec 07 or KNOWN_LIMITATIONS.
**Documented.** By RM-33's wording only. A user reading a section called `rf_envelope` / `allowed_bands` as a safety limit is told nothing.
**Status.** VERIFIED for the check; the out-of-band power depends on the waveform.
**Smallest correction.** Owner's choice: either require `[f - rate/2, f + rate/2]` inside one band for a transmit channel (conservative, one comparison), or rename or document the member as a carrier-frequency limit (a KL entry and the Python docs).
**After freeze.** Tightening the check refuses profiles that run today: breaking. Decide before.

## 3. SILENT: the daughterboard LO lock is never read; an unlocked tune gives a clean-looking Run at the wrong frequency

**Claim.** After a tune the Module reads back UHD's computed frequency, not whether the LO locked. UBX, OBX and CBX/SBX expose `lo_locked`; nothing asks for it.

**Scenario.** A board that fails to lock (bad reference distribution on the daughterboard, hardware fault, a band edge): `connect(..., frequency=5.8e9)` succeeds, the `applied` row shows `difference` about 0, captures and transmits carry no event or mark, and the signal is off frequency or noise.

**Evidence.** `apply` sets and reads back only rate, freq, gain, antenna: `crates/ezsdr-radio-uhd/src/uhd.rs:1409-1500`; `configure`: `provider/core.rs:1437-1490`; no `lo_locked`/sensor call for a channel anywhere in `crates/ezsdr-radio-uhd` (only `uhd_usrp_get_mboard_sensor` for `ref_locked`). UHD publishes the sensor and does not check it itself: `db_ubx.cpp:505-566, 817-830`, `db_sbx_common.cpp:163, 228`; no `lo_locked` use in `multi_usrp.cpp`.
**Documented.** No (not in specs 07/18 or KNOWN_LIMITATIONS; UR-27 monitors only the 10 MHz).
**Status.** VERIFIED that it is not read. INFERRED how often an X3xx board actually fails to lock (never reported in the bench records I grepped).
**Smallest correction.** After each frequency apply, read the channel's `lo_locked` (where the sensor exists; wait a few ms) and refuse the configuration as UR-12 refuses an antenna mismatch.
**After freeze.** A new refusal of a broken state: not a user break.

## 4. SILENT: a short or timed-out transmit send ends the burst or repeat for good, with no event

**Claim.** When `tx_send` takes fewer samples than given (1 s timeout), the Module abandons the burst, including an endless repeat, and writes only a `rejected` row in its Manifest section. No `radio.*` event. The Kernel burst record says it ended by `stop`.

**Scenario.** `sdr.tx.repeat(x)`; minutes later a send stalls once. Transmission stops, the Run goes on, `events()` is empty, later captures are of silence. The Manifest has `rejected: "UR-22: a send did not complete within 1 s"` and a burst with `end: "stop"` although nobody stopped it.

**Evidence.** `provider/tx.rs:789` (held tail) and `:841-865` (`Ok(accepted)`: `reject_note` only; the `Err` arm calls `device_failed`, which does emit `COMMAND_REJECTED`); `abandon` `tx.rs:1287-1335` closes the tracker with `BurstTracker::stop`, `crates/ezsdr-kernel/src/stream/burst.rs:406`, `BurstEnd::Stop` = "The Run stopped" (`burst.rs:154`). The tests pin only the Manifest row (`tx.rs` near 4838-5045). Spec 18 UR-22: "a failed or short send ... end the repeat by the abandon above", no event named.
**Related.** The same note-only form is at `tx.rs:1146` ("the transmit timeline expired; burst not resumed"); there a device underflow report will normally follow and emit `TX_UNDERFLOW` (not traced to the end).
**Documented.** UR-22 (abandon), not that it is unannounced; not in KNOWN_LIMITATIONS.
**Status.** VERIFIED in code; how often a real X310 returns a short send without the link also being declared lost is INFERRED.
**Smallest correction.** Emit `radio.COMMAND_REJECTED` (naming the burst's Action, as `refuse` does) or `TX_UNDERFLOW {cause: lost}` on the short-send arms.
**After freeze.** The event is additive. A truthful `BurstEnd` variant grows a closed Kernel enum (new document version under OV-12b): cheaper before.

## 5. SILENT: a transmit or receive gain is moved to the 0.5 dB grid and the Python client says nothing

**Claim.** `gain_db` coerces with default policy `warn`; the warning is recorded, and the client never raises it as a Python warning.
**Scenario.** `connect(..., tx_gain=10.3)` or a later `repeat(x, gain={0: 10.3})` runs at 10.5 dB; a sweep in 0.1 dB steps yields groups of identical points. The getter and `effective` show 10.5 if looked at.
**Evidence.** RM-8/RM-27 (`design/07-radio-model.md:102, 326`); `channels.rs:743, 758-763`; `python/ezsdr/session.py` has no handling of coercions or admission warnings (its only `warnings.warn` is the record bound, line 120).
**Documented.** RM-8; the value is visible to a user who reads it back.
**Status.** VERIFIED for coercion and the client's lack of a warning; I did not trace where the Kernel puts a Session change's warning.
**Smallest correction.** One `warnings.warn` in the client for a coercion in the reply or `effective`.
**After freeze.** Additive.

## Looked at and dropped
- UHD frequency clipping and frequency/gain read-back not refused (UR-12): the layout's ranges and steps match UHD's for UBX/OBX/CBX, so I found no reachable clip; the getter side is KL-23.
- Rate and antenna: read back and refused on mismatch.
- Non-lost receive metadata errors: only `rx_errors`, but a stream that stays quiet for 1 s is declared lost (`provider/rx.rs:676-688`).
- `TX_UNDERFLOW`, `TIME_ERROR`, `LATE_COMMAND`, `START_LEAD_SHORT`, `CLOCK_LOST` paths: events are emitted. PPS unmonitored is stated in UR-27.
- `image`/`links`/`master_clock_hz` inert, default 1 GHz, path delay 45: B3, B6, B9.

## Not read
Spec 18 beyond the rules cited (read by grep and excerpts, not end to end); spec 07 RM-37 to RM-42 in detail; the Replay paths (`provider/replay.rs`, `replay.rs`, `cpp/replay.cpp`, `fake_replay*.rs`, `ezsdr-radio/src/replay.rs`); `staging.rs`, `timeline.rs`, `segment.rs`, `records.rs`, `measurement.rs`; `authority.rs`, `set_time.rs`, `host.rs`, `bundle.rs` (so time setting and multi-device behaviour are not reviewed); most of `control.rs`; test code except where cited; the Kernel's admission beyond the update path (which does run the envelope check on a component's update).
