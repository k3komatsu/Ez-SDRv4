# Silent-behaviour search, slice: Python client, examples, README

Read-only. No server run, no build, no hardware. Two facts were checked with `python3 -B` (finding 1: attribute assignment; finding 4: float truncation).
`session.py` below is `python/ezsdr/session.py`.

Counts: SILENT 9, GUESS 1, DEAD 0 new, PAPERED 0 new. Ordered most harmful first.

## 1. SILENT: assigning a setting to the wrong object succeeds and does nothing

```python
with ezsdr.connect(rx={0: [0]}, tx={0: [0]}) as sdr:
    rx = sdr.rx
    rx.frequency = 2.4e9      # no error, nothing sent, rx.frequency now reads 2.4e9
    sdr.tx.gain = 20          # no error, nothing sent
    sdr.rx_channels[0].freq = 2.4e9   # typo: same
    y = rx.capture(10_000)    # taken at the default 1 GHz
```
- `frequency`, `gain`, `antenna` are properties of `_Channel` only (session.py:563-576). `_Stream`, `Rx`, `Tx` (579, 655, 839), `Radio` (941) and `Session` have no such property, no `__slots__` and no `__setattr__`, so Python creates a new attribute.
- `rx.frequency` on a held object returns the written value, so it looks confirmed.
- `sdr.rx.gain = 20` is the natural spelling (the Vision's own reviews write it: `design/archive/v4-vision-rereview.md:92`). EA-16 says these aliases "have stream, not channel, attributes"; nothing tells the user at the moment.
- Not in KNOWN_LIMITATIONS. VERIFIED.
- Correction: `__slots__` (or a refusing `__setattr__`) on `_Channel`, `_Stream`/`Rx`/`Tx`, `Radio`, `Session`.
- After freeze: breaks only code that stores its own attributes on these objects. Small, but do it before.

## 2. SILENT: a waveform beyond full scale is clipped, and on a USRP nothing records it

```python
x = np.fft.ifft(symbols)          # peaks above 1, or an int16 IQ array
sdr.tx.repeat(x)                  # admitted; transmitted clipped to +-1
```
- Client checks only finiteness (session.py:284-294; docstring of `repeat` says nothing about range). EA-17 says integer arrays "keep their meaning (an amplitude)", so int16 codes are sent as amplitudes of thousands.
- RM-13 (`design/07-radio-model.md:159`): each component is sent as `clamp(rne(x*32767))`, "this adds no refusal".
- Mock counts saturations into the Manifest section `stats.tx_clipped` (`crates/ezsdr-mock-radio/src/lib.rs:2929`), which nobody is told to read; the client's warning reads only record bounds (session.py:92-112). `crates/ezsdr-radio-uhd/src` has no `tx_clipped` (grep).
- The only hint is a comment in `examples/ofdm_ber.py` (`build_frame` asserts `< 1`). Documented as a rule (RM-13), not in KL. VERIFIED for client and Mock; the UHD send path was not read line by line.
- Correction: the client refuses (or warns about) a component outside the range `Q` holds, in `_cf32`. A component-generated waveform still needs a count on the UHD side.
- After freeze: refusing breaks scripts that rely on clipping. Decide before.

## 3. SILENT: `capture()` returns a clean array for a capture the Run marked as faulty

```python
sdr.tx.repeat(x)
y = sdr.rx.capture(1_000_000)     # a TX underflow or a late burst happened inside it
```
- TX_UNDERFLOW, TX_DISCONTINUITY, TIME_ERROR, LATE_COMMAND, ALIGNMENT_ERROR and others default to `mark_artifact` (`crates/ezsdr-radio/src/lib.rs:273-282`).
- The Kernel writes marks only at Manifest assembly (`crates/ezsdr-kernel/src/coordinator/ending.rs:131`, `record_marks` at 464-489), so the artifact in `sink.CAPTURE_WRITTEN` carries none.
- `_hides` judges partial, clocks, channel count, gaps, validity; never `marks` (session.py:316-340). `Piece` has no marks. `close()` warns about nothing but record bounds (session.py:92-112).
- So the user learns of it only by `wait_for`/`events` for the right kind (see 7, 8) or by reading `manifest["artifacts"][..]["marks"]` after the Session ended, for an array they can no longer match to an artifact unless they used `request()`.
- Relative of A32 (marks missing past 1000 events), but this is every capture, from the first event. KL mentions marks in passing (KL-8, KL-48), never that `capture()` ignores them. VERIFIED (which of these events also leave a gap was not traced; TX-side ones do not concern the receive continuity).
- Correction: `close()`/`ezsdr.run` warn once when any artifact carries marks (same place as `RecordBoundWarning`). Marks at capture time would need a Kernel change.
- After freeze: a warning is additive; raising would break.

## 4. SILENT: `capture(n)`, `request(n)` and `next_at(period=)` truncate a non-integer

```python
y = sdr.rx.capture(249e-6 * 1e6)          # 248.99999999999997 -> 248 samples
t = sdr.rx.next_at(t0, len(x) * 1.0 - 1e-9)   # period truncated: one sample short per period, drifting start
```
- `int(n)` at session.py:1224, 1232, 1235; `int(period)` at 722, 739. `capture(True)` and `capture("100")` are accepted the same way.
- `start(samples=...)` refuses exactly these (`_samples`, session.py:232-236), so the intent is already in the code.
- 28 % of `(k µs) * 1e6`, k = 1..99999, truncate one short.
- A period of `rate * T` with rounding error gives a waveform alignment that slips one sample per period, the thing `next_at` exists to prevent.
- Not documented. VERIFIED.
- Correction: use `_samples(n)` in `_request` and `Output.capture`; the same for `period`.
- After freeze: breaks callers passing floats. Fix before.

## 5. GUESS: `waveform()` drops the channel count the caller's array had

```python
w = ezsdr.waveform(x2)        # x2.shape == (2, 1000)
sdr.run(spec_with_one_tx_channel, inputs=[w])   # sends a 2000-sample interleave of both on one channel
```
- A 1-D array for a two-channel stream likewise becomes half-length, alternating samples per channel.
- `waveform` keeps only the bytes of `_cf32(x)` (session.py:266-281); the `ArtifactRef` has no channel field; RM-13 derives length as `size_bytes / (8 * channels of the stream)` and refuses only a non-integer. `Tx.repeat` checks the count (session.py `_check_channels`), so the Session path is safe and the Spec path is not.
- An `(n, 2)` array (columns as channels) is also accepted and sent planar.
- Not documented. VERIFIED (client and RM-13).
- Correction: an optional channel count in the input reference, checked where the stream is known (relative of A6); no client-only fix exists.
- After freeze: additive member is allowed (OV-12b), but old references stay unchecked.

## 6. SILENT: a coerced setting is only logged

```python
ezsdr.connect(rx={0: ezsdr.Stream([0], sample_rate=150e6)})   # runs at 100e6
sdr.rx_channels[0].gain = 10.3                                # applies 10.5
```
- RM-8 takes the nearest grid value, lower on a tie, so 150 MS/s becomes 100 MS/s (200/1 and 200/2 are equally near).
- A Session's policy is `warn` (SB-45); the "warning" is a `Warning` object in the PrepareReport/Manifest (`crates/ezsdr-kernel/src/plan/coercion.rs:81`). `connected` carries none, `python/ezsdr` never mentions coercion, and the channel setter discards the entry that holds it (session.py:527-531).
- The user sees it only by reading the getter back. Documented (RM-8, SB-45, getter docstring; `test_easy_api.py:1391-1399` pins the manifest preview). VERIFIED.
- Correction: the client warns once when a value asked in `connect`/`start`/a setter differs from `effective` (no protocol change).
- After freeze: a warning is additive. Refusing sample-rate coercion would break.

## 7. SILENT: `wait_for` has one cursor for all kinds, and the docstring says otherwise

```python
sdr.wait_for(["sink.CAPTURE_WRITTEN"], 1)   # returns event 7
sdr.wait_for(["radio.RX_OVERFLOW"], 1)      # an overflow at event 3 -> None: "no overflow"
```
- `self._waited` is shared and set past whatever was returned (session.py:1431-1436).
- Docstring (session.py:1421): "the next event of one of kinds that this method has not yet returned". The overflow has not been returned, yet never will be. The spec (`16-easy-api.md:151`) states the real behaviour ("has not yet waited past"). VERIFIED.
- Correction: search from the start and skip the indices already returned, or fix the docstring and point to `events()`.
- After freeze: changing which events come back would change behaviour. Decide before.

## 8. SILENT: `wait_for` with a kind that does not exist times out like "nothing happened"

```python
assert sdr.wait_for(["radio.TX_UNDERRUN"], 1) is None   # the kind is TX_UNDERFLOW
```
- The server parses `EventKind` for shape only (`crates/ezsdr-kernel/src/event.rs:75-82`) and compares (`coordinator/stepping.rs:617-628`). A bare string instead of a list is refused loudly (single letters have no dot); a plausible misspelling is not.
- Not documented. VERIFIED (server dispatch read; no schema-level check seen on the way).
- Correction: the server refuses a kind the Run's registry does not hold.
- After freeze: newly refuses requests. Before.

## 9. SILENT (relative of B4): a late transmit instant is moved, and `repeat` returns as if it were met

```python
t = sdr.after(0.001); do_slow_python(); sdr.tx.repeat(x, at=t)   # sent later, no exception
```
- `start_repeat` compiles with `send_asap_and_flag` (RM-12); the only trace is a `radio.TIME_ERROR` event, and the submit reply's `refused` holds only COMMAND_REJECTED (EA-11), so `Tx.repeat` returns the admitted entry. The capture booked at the same `t` then has a different offset (timed loopback, delay estimates).
- Docstring says `at` is the instant "its first sample goes out" (session.py `Tx.repeat`). B4 covers only capture. Only `examples/bench_loopback.py` counts TIME_ERROR; `timed_loopback.py`, `ofdm_ber.py`, `replay_capture.py`, `simulation_then_hardware.py` do not.
- INFERRED: from RM-12/RM-14 and the client; neither Provider's late path was traced, nor KL-13 read.
- Correction: with B4: raise or warn when a submit produced TIME_ERROR.
- After freeze: raising breaks; before.

## 10. SILENT, minor: `aligned()` does not apply to `stop`, `set` or channel values

```python
with sdr.aligned(t):
    sdr.tx.stop()      # stops now, not at t
```
- `Session.stop` sends no time (session.py:1472); EA-16 lists only the four calls that take the instant. `set` is documented in its docstring; `stop` is not. VERIFIED (client).
- Correction: refuse `stop` inside the block. After freeze: breaks. Before.

## Looked at, nothing to report

- Channel and stream list indices equal their numbers, because RM-30's effective set holds every channel and stream.
- Capture width (cf32/sc16) tracking, artifact ownership, gap and partial refusal, record-bound warning, interrupted-call handling: failures are loud.
- Examples and README: no claim found that the code contradicts beyond B6 (45 samples) and B3, already known. `examples/env/receiver.json` names a `mock_then_hardware.py` that no longer exists (cosmetic).

## Not read

- `python/tests/*` except grep hits; `ezsdr-server` except `wait_for`; Provider late-policy and UHD send code.
- `design/16-easy-api.md`: read through EA-19 and the start of §5 (the test table); §5 onward and §6 not read.
- `KNOWN_LIMITATIONS.md`: headings, KL-21 to KL-24 and grep hits for coercion, clipping and marks; other entry bodies not read.
