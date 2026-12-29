# Examples

Each example, `gated_frames.py` excepted (below), is one script that runs unchanged on the **Mock** (software, no hardware, the default) and on an **X310**, prints its key
numbers and saves a PNG when matplotlib is installed (without it, numbers only; `EZSDR_FIGURES` names the directory, default the current
one). They use the public Easy API and numpy; the signal processing in them is their own code.

```sh
pip install numpy matplotlib        # matplotlib is optional
cargo build -p ezsdr-server         # the Mock
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" PYTHONPATH=python python3 python/examples/timed_loopback.py
```
What the simulated radio hears by default, when a call returns, how to change a gain, and which exception to catch: [the first five minutes](../../README.md#the-first-five-minutes). (The examples that ask for a channel of their own merge it from `env/`.)

*(Using `cargo metadata` resolves the absolute binary path even when `.cargo/config.toml` sets a custom `target-dir`.)*

On an X310 build the server with `--features uhd` (inside the dev image, `ezsdr-v4-dev:uhd4.10`), point `EZSDR_SERVER` at it and
`EZSDR_PROFILE` at a BindingProfile for the radio (the profile must place `rx0_sc16`, as the default does; `plan/phase8/bench.md`
has the bench profiles). With `EZSDR_PROFILE` set, the examples pass no profile of their own, so the environment sections they
ask for on the Mock (JSON files in `env/`: the channel and faults of `sim.channel` and `sim.faults`, merged into the default profile; no example names a simulation section) are the profile's, and the "set" values are not known. `EZSDR_TX_GAIN_DB` and
`EZSDR_RX_GAIN_DB` set the gains (default 0 dB); an example that sweeps the transmit gain on hardware runs one point at `EZSDR_TX_GAIN_DB` unless `EZSDR_TX_GAINS=g1,g2,...` names the values. Transmit only into attenuators: the loopback needs at least 30 dB of attenuation.

A profile that lets an example transmit on a USRP must say where it may (without this section `connect` is refused), for instance
`"radio.rf_envelope": {"allowed_bands": [{"lo_hz": 2.40e9, "hi_hz": 2.48e9}], "max_gain_db": 0.0}` in `environment`. A band holds for
everything a channel radiates, centre plus and minus half its sample rate: at 1 GHz (the default frequency is the board's own: 1 GHz, CBX 2.45 GHz, Basic and LF 0 Hz) and 1 MS/s that is 999.5 to 1000.5 MHz,
and `replay_capture.py`, which transmits 200 MS/s, needs 100 MHz on each side of its centre.

**`timed_loopback.py`: sample-exact timing.** Books a transmitted chirp and a capture for the same device instant
(one `with sdr.aligned(sdr.after(0.05)):` block), ten times, and prints the sample index where the correlation peaks. On the Mock that index is the channel
delay (25 samples) plus the simulated radio's own 45-sample path delay, ten times the same: 70. On a USRP it is the loopback's latency, again
the same every time (a spread of 0). Saves `timed_loopback.png`: the ten captures' magnitudes, which all step up at the same sample.

**`sweep.py`: reproducible sweeps.** One `ezsdr.run` per receive gain, each a Run of its own with a Manifest. It prints received power
against gain (on the Mock, which hears -40 dBFS of seeded noise at 0 dB gain: 10 dB more gain, 10 dB more power) and, per point, what
the Manifest identifies it by: the Spec hash, the gain the radio ran with and the capture's hash. The first point runs twice: on the
Mock the capture hash is the same (the Run is deterministic), on an X310 the Spec hash is and the capture hash is not (the noise is
real). Saves `sweep.png`.

**`scheduled_run.py`: an experiment as a document.** Start from it to write a `schedule`: one burst and two captures at instants counted in
samples from the start of the Run, run by `ezsdr.run`. On the Mock the burst is at sample 70 of the first capture, and the second capture hears only noise. What to know when you write your own:

- `duration` (seconds from the start) ends the Run, or a scheduled `{"kind": "stop"}` action does. What does not fit before the end is cut or not done, so leave room for the last capture: a capture that has not begun by then raises `ezsdr.Rejected`, a burst is dropped without a word (a known gap).
- `result.capture("rec")` returns the one capture of the output `rec`. With several, name one: `result.capture("rec", 0)`, in the order they finished. A capture the end cut short raises `CaptureGap`.
- A value, a verb or a key the radio or the recorder refuses raises at `ezsdr.run`; a refused stop of one stream only warns.
- `reference, data = ezsdr.waveform(x)`: the burst holds `reference`, and the samples are passed beside the document, `inputs=[(reference, data)]`.

**`simulation_then_hardware.py`: try it on the Mock channel, then on hardware.** A receiver (delay, gain and SNR of a known chirp) is tried
on the Mock channel (`env/receiver.json`: a coupling 3 dB down, a delay of 40 us, receive noise of -40 dBFS) while the transmit gain
sweeps 0 to 18 dB, and each estimate is printed beside the value that was set: the delay exact, the gain and SNR within a fraction of a
dB. With `EZSDR_PROFILE` set the same receiver code measures the X310 loopback at the gains `EZSDR_TX_GAINS` names. It also asks for a
transmit gain of 100 dB (no profile accepts it): the UBX allows 0 to 31.5 dB, and the Mock refuses the request at `connect` with
`RM-8: 100 is outside 0..31.5`, as the X310 does. Saves `simulation_then_hardware.png` (Mock only).

**`replay_capture.py`: a receive Replay segment.** Two receive channels record 200 MS/s into the device memory (`rx_replay: true`,
`link_gbps: [10]`; on the Mock the example adds both to the default profile's selector) while the same radio's host transmitter sends
a chirp on channel 0 at the same instant, then the segment is read out after the record. In one `aligned` block, `start(samples=n)` books 2 ms
(quick) or 20 ms of samples a channel and `request(n)` asks for them; `result` after the block waits for the readout (the default timeout counts it) and the correlation
finds the marker at the simulated radio's transmit path delay (45 samples). With `EZSDR_PROFILE` set the profile is used as
written: its selector needs `"rx_replay": true`, `"link_gbps": [10]`, two receive channels and a transmit channel on the same
device as receive channel 0; it transmits, so put at least 30 dB of attenuation in the loopback. Saves `replay_capture.png`.

**`cfo_estimate.py`: carrier frequency offset.** Transmits a constant at 1 GHz and tunes the receiver `delta` below it (5 offsets from -250 kHz to +250 kHz, inside the
receiver's passband), restarting the receive stream on each (`sdr.rx.stop()`, `sdr.rx.start(frequency=...)`). The estimate is the phase of the lag-1 autocorrelation, after the
24-sample settling head of each start (KL-47); the table prints the offset asked for, the one the Session accepted (tx minus rx frequency as the Session holds them, not a device read-back), the estimate and the error. On the Mock
(`env/cfo_estimate.json`: a delay of 2.345 us, receive noise of -46 dBFS) the error is under a few Hz. On an X310 (2026-12-21, OBX, slot A TX/RX through 30 dB to RX2, gains 0 dB, UHD 4.10) the errors were 11.6, 30.1, 18.6, -128.9 and -9.1 Hz at -250 000, -1 000, 1 000, 50 000 and 250 000 Hz; where the larger error at 50 kHz comes from (the front end's image or leakage, a residual of the tune) is not examined, and the accepted difference is the Session's, not a device read-back. Saves `cfo_estimate.png`.

**`gaps.py`: captures that stay honest.** Provokes a gap in the receive stream: on the Mock an `rx_overflow` written into `sim.faults`
250 ms after T0 (`env/gaps.json`), on a USRP a capture of one second at `EZSDR_RATE` (default 100 MS/s; raise it if no overrun comes). The capture is booked 0.2 s ahead, so that its request is at the recorder before its first sample. `capture` raises
`CaptureGap` before reading a byte, `sdr.pieces(e.artifact)` returns the runs without a gap, and the example prints each piece's start
sample and length and the gap between them (on the Mock: 50 000 samples, a gap of 144 996 samples, 50 000 samples), then shows that
the next capture is whole. Saves `gaps.png`: the pieces on a time axis.

**`gated_frames.py`: keeping requests waiting, and joining a frame by time (needs the example server).** A transmitter repeats a 3 000-sample chirp (a frame) and then silence;
a squelch component between the radio and the recorder passes the 2 000-sample blocks that hold signal and leaves the rest out, so the recorder hears the frames in runs with the silence missing
between them (gaps of cause `Omitted`). The receiver keeps three requests waiting through `sdr.output("rec")` and adds one each time the oldest ends or times out (a request that has waited
12 ms is cancelled and `out.pieces` raises `CaptureTimeout`, whose `artifact` holds what it had), joins each piece to the one before it when its SampleClock time is the other's end, and finds the frames by correlation: on the Mock every frame
is at the same place of its 20 000-sample period, and each crosses the boundary of two captures. It is the one example that does not run on the shipped server: **the shipped `ezsdr-server` has no
squelch** (it ships no component implementation, NX-3), so a `connect` with this example's `session_spec` ends `Failed` at prepare and `RunEnded` says so. Build and name the example server:
`cargo build -p ezsdr-acceptance --bin ezsdr-example-server`, `EZSDR_EXAMPLE_SERVER=<target>/debug/ezsdr-example-server`. The example server also compiles in two example stages for the simulated radio, `lab.memory_polynomial` and `lab.phase_noise`, and an example RF front end, `lab.iq_mixer` (`ezsdr-example-server --list-stages` lists them with their versions and kinds). The squelch is a demonstration of a
component a Session feeds a Sink from, not a product API: its one parameter (`ext.ezsdr.exec.native.squelch.threshold`) and its blocks are the example's, and the profile and the `session_spec`
name the component and its ports alike (`_squelch.py`). It runs in simulation only: it transmits, so with `EZSDR_PROFILE` set it refuses. Saves `gated_frames.png`.

**`ofdm_ber.py`: a communication example.** An OFDM link in numpy (64 subcarriers, 52 used, 16-sample cyclic prefix, QPSK, four training
symbols and 30 data symbols a frame). The frame start comes from the timed booking, as in `timed_loopback.py`; a correlation with
the training symbols fine-syncs it within the first frame's length (a point with no clear peak is reported "no frame found"); the
training symbols give the channel and the noise, a one-tap equalizer decides. The experiment is the same on both: the transmit gain
is swept (on the Mock 0 to 12 dB against receive noise of -30 dBFS, `env/ofdm_ber.json`; on an X310 the gains of `EZSDR_TX_GAINS`), and the
table gives BER against Es/N0 with QPSK's theory beside it (the measured BER is above it by the cost of the receiver's own channel
estimate: about 1 dB), the Es/N0 coming from the receiver's own estimate and, on the Mock, from the gain law as well. Saves
`ofdm_ber.png`: the BER curve and a constellation.

The smoke tests are `python/tests/test_examples.py`: each example on the Mock in a short configuration, held to its key result.
