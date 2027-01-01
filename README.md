# Ez-SDR v4

Ez-SDR v4 is a clean-sheet Rust rewrite of Ez-SDR — an SDR experiment runtime built around a small experiment microkernel (the Core tier) and replaceable Modules, with software simulation (`MockRadio` + `SimulationChannel`) treated as a first-class execution target equal to physical SDR hardware (USRP X300/X310 via UHD 4.10).

Phases 1–8 (Kernel, Radio Model, Simulation Engine, MockRadio, SimulationChannel, Native Executor, Server & Python Easy API, Native UHD Provider, Mock <-> X310 parity), RFNoC Replay transmit (8c) and Phase 10 (in-experiment native components) are accepted, and receive Replay (`rx_replay`: record into the device memory, then read out) is implemented, as is the use of several USRPs together (8b), whose remaining bench checks come before the v4.0 release. The v3 line lives in a separate repository.

## Quick Start (Software Mock — no hardware required)

Requires Rust (`>= 1.85`), Python (`>= 3.9`), and `numpy`:

```sh
cargo build -p ezsdr-server
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" python3 python/examples/minimal.py
```

See [python/examples/README.md](python/examples/README.md) for runnable examples (timed loopback, reproducible sweeps, simulation-to-hardware, gap handling, and OFDM BER run unchanged on Mock and X310; `gated_frames.py` is simulation-only and requires `ezsdr-example-server`).

## The first five minutes

Without a profile the radio is simulated, and its default channel is a cable from transmit channel 0 to receive channel 0: 0 dB, no noise, 45 samples late at any sample rate (the default is 1 MS/s). No other receive channel hears anything. A `sim.channel` section you write yourself replaces that whole channel: one without `couplings` has no cable, only its noise. A fault's `at_ns` counts from the start of the Run (`connect` returns about 1 ms after it), and at 1 MS/s one `rx_overflow` loses about 145 ms. The gains of both ends apply (0 dB unless set), and full scale is 1. A capture with samples at full scale warns: lower the receive gain. No warning does not prove that a real receiver was not overloaded (KL-72).

The path also turns the carrier's phase by an arbitrary angle, as on a USRP, and each receive restart changes it: estimate the phase from the data, and do not expect `y` to equal `x`. A frequency is 1 GHz unless set. Set a rate with a stream: `rx={0: ezsdr.Stream(0, sample_rate=10e6)}`.

### When a call returns

A call returns when what you asked for has happened and, on a short cable, has reached the receiver:

| Call | It returns |
|---|---|
| `sdr.tx.repeat(x)`, `sdr.tx.switch(x)` | when the first sample of `x` is out. `x` repeats until `sdr.tx.stop()` |
| `sdr.tx.send(x)` | when the last sample is out. `x` is sent once |
| `sdr.tx.stop()` | when nothing more comes out. It cuts inside a period and cancels what was booked |
| `sdr.rx.start()` | when the stream receives. A running one must be stopped first |
| `sdr.rx.start(samples=n)` | just before the first of its `n` samples, of which the first 24 at most are zeros while the filters settle (KL-47). Then the stream stops by itself |
| `sdr.rx.stop()` | at once. Nothing is received until the next start; one booked for later stays booked |
| `sdr.rx.stop(b)` | at once. Only the start that returned `b` ends, or never begins |
| `sdr.rx.capture(n)` | with the next `n` samples, counted from the call. `CaptureTimeout` if the stream is stopped or stops too early |
| `sdr.rx.request(n)` | at once. It takes the same samples; `sdr.rx.result(r)` waits for them |
| `sdr.rx.cancel(r)` | at once. That request is withdrawn; returns what it had recorded, or `None` |

So `repeat` and then `capture` hears the signal, and `stop` and then `capture` hears silence. No `sleep` is needed. Stopping an idle stream does nothing. The `tx` calls, `rx.start` and `aligned` return at once with `wait=False`.

After `stop` returns, nothing sent before it is on the air. One exception: a `tx_replay` radio whose port did not confirm the stop may still be transmitting. A warning then says so (KL-58 in [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)).

A call that the radio refuses, or whose start fails, raises `ezsdr.Rejected`. Then nothing was sent, except when its text says that this is not known: call `stop()` on that stream before you try again. A refusal sets back the frequency, gain or antenna the call had set. A start that was booked and then failed keeps them.

**What must happen at the same time goes into one block.** Here a burst and the capture that records it:

```python
with sdr.aligned(sdr.after(0.05)):           # an instant 50 ms from now
    sdr.tx.send(x)
    r = sdr.rx.request(len(x) + 100)         # 100 more samples for the delay of the path
y = sdr.rx.result(r)
```

The calls in the block only book, and what they book begins at that instant, also on several radios (`sdr.radio(name)`), which share one clock. (A `switch` takes the first end of a period after it.) Leaving the block waits for its starts and sends, not for its requests. So a `capture` after the block begins too late for them: `request` inside the block what you need from the first sample on.

#### How soon

Without `at`, an idle transmit stream starts about 5 ms after the call, and `rx.start` 10 to 15 ms after it. `switch` takes 12 ms or more, until a period of the old waveform ends. These are the simulator's times, which follow what is declared for the X310.

#### Naming an instant: `at=`

`repeat`, `send`, `rx.start`, `capture` and `request` take `at=t`. A `t` that has passed is an error (except for a capture on a receive Replay radio or behind a component, whose samples can still come). `sdr.tx.repeat(x, at=t)` returns after `t`, so the next line cannot use `t` again: use a block. Name an instant ahead with `sdr.after(seconds)`, not `sdr.now`: the simulator's time stands still between calls and may still take it, a USRP does not.

#### Changing a value

Gain (in dB), frequency and antenna change only while the stream is at rest, else the change is refused. A receive stream runs from `connect` until `sdr.rx.stop()`. A transmit stream runs from `repeat` or `send` until `sdr.tx.stop()` or the end of the `send`; what is booked counts too. During `rx.start(samples=n)` a new receive value is accepted, but it is for the next start. A transmit gain sweep:

```python
import ezsdr, numpy as np
x = 0.25 * np.exp(2j * np.pi * np.arange(1000) / 100)
with ezsdr.connect(rx={0: 0}, tx={0: 0}) as sdr:
    for g in (0, 6, 12):
        sdr.tx.stop()                           # nothing left to send: the value can change
        sdr.tx.repeat(x, gain={0: g})           # returns when the repeat is out
        print(g, np.abs(sdr.rx.capture(1000)).max())
```
For a receive gain it is `sdr.rx.stop()`, then `sdr.rx.start(gain={0: g})`.

#### Noise and other channels

The simulated channel is part of a **profile**, the document that says which radio, recorder and channel a Session uses. Take the one `connect` uses, change it and give it back:

```python
import ezsdr, numpy as np
with ezsdr.connect() as sdr:
    profile = sdr.profile
profile["environment"]["sim.channel"] = {
    "couplings": [{"tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": -10, "delay_ns": 0}],
    "noise_dbfs_at_0db_gain": {"radio": -40},
}
with ezsdr.connect(profile, rx={0: 0}, tx={0: 0}) as sdr:
    print(np.std(sdr.rx.capture(10000)))        # about 0.01: noise of -40 dB, no signal yet
```
The noise comes from a seed (`sim.seed`): two Sessions hear the same noise. [env/gaps.json](python/examples/env/gaps.json) shows a fault.

#### Keeping a recording

`np.save` keeps the array. `sdr.rx.capture(n, keep=True)` also leaves a SigMF file (16-bit I and Q, not `complex64`) in the Session's directory, `sdr.dir` (a profile you give names its own: one taken from an earlier Session, that Session's); the Manifest names it:

```python
import json, ezsdr
from pathlib import Path
with ezsdr.connect(rx={0: 0}) as sdr:
    sdr.rx.capture(1000, keep=True)
artifact = json.load(open(sdr.manifest_path))["artifacts"]["rec"][0]
y = ezsdr.samples(Path(artifact["uri"].removeprefix("file://")).read_bytes(), artifact)   # (channels, n)
```

#### An experiment as a document

`ezsdr.run` runs an experiment written as one document, a Spec, with everything that happens in it on a schedule: [scheduled_run.py](python/examples/scheduled_run.py).

#### Receive Replay

A radio connected with receive Replay (it records into its own memory and reads out afterwards) receives nothing by itself. `sdr.rx.start(samples=n)` records, and `sdr.rx.capture(n)` reads that recording. Ask before the recording begins: on the next line, or with `request` in the same block. A `capture` that comes after a call that waited (`send`, `sleep`) raises `CaptureTimeout`.

### Instants, streams and errors

Streams and channels can have names: `tx={"TX_A": 0}` gives `sdr.tx_streams["TX_A"]`. Captures of a repeated waveform all begin at the same place in it (its first sample, plus the delay of the path) with `sdr.rx.capture(n, at=sdr.rx.next_at(t0, len(x)))`, where `t0` is the instant given to `repeat` and both streams have one rate.

An instant (`sdr.now`, `sdr.after(s)`, the `start` of a piece) compares, and counts in seconds. `t1 - t0` is a `float`; adding seconds rounds up to a tick of the clock. Instants of two Sessions do not go together (`ezsdr.Error`).

```python
import ezsdr
with ezsdr.connect(rx={0: 0}) as sdr:
    t0 = sdr.after(0.05)
    captures = {}
    for t in sorted([t0 + 0.02, t0 + 0.01]):      # one stream's captures are asked for in their order
        with sdr.aligned(t, wait=False):
            captures[t - t0] = sdr.rx.request(1000)
    for seconds, request in captures.items():
        print(seconds, "s:", sdr.rx.pieces(request)[0].start - t0, "s")
```

It is also a dict, `{"domain": ..., "ticks": n}`, as Specs and Manifests write it. One you build yourself, `{**t, "ticks": n}`, is a plain dict: it can be given as `at`, and compared with an instant, but takes no seconds.

With several streams, `sdr.rx` and `sdr.tx` are stream 0; the others are in `sdr.rx_streams` and `sdr.tx_streams`. To capture both channels together put them in one stream, `rx={0: [0, 1]}`. Without a profile every receive stream can be captured; a profile of your own needs a recorder for each stream you capture. A profile's `environment` section under `sim.`, `radio.`, `sink.` or `ezsdr.` that does not exist (a misspelling) is refused, and a real radio refuses every `sim.` section; a section of your own name is kept as a note.

| Catch | When |
|---|---|
| `ezsdr.Rejected` | the radio, the recorder or the Kernel refused a value or a command |
| `ezsdr.CaptureTimeout` | no capture within the timeout (is the stream receiving?) |
| `ezsdr.CaptureGap` | the capture is not one whole run of samples, or started later than asked: `sdr.pieces(e.artifact)` |
| `ezsdr.ServerError` | the server refused a request: a `connect` or `run` it cannot set up, an artifact no longer held |
| `ezsdr.RunEnded` | the Run is over, or ended during `connect` (a `ServerError`) |
| `ezsdr.ProtocolError` | the server is gone, or the Session is closed (a `ServerError`) |
| `ezsdr.Error` | all of the above, and most bad arguments |

Some bad arguments raise Python's own exceptions instead: a duration (`ValueError`, `TypeError`), an assignment that would do nothing (`AttributeError`), an unknown stream or channel name (`KeyError`).

## What did not go as asked
Asked and not done is an exception; done, but not as asked, is a warning (`ezsdr.EzsdrWarning`):

```python
try:
    sdr.tx.repeat(x, at=sdr.after(0.001))        # a time the radio cannot meet
except ezsdr.Rejected as refused:
    print(refused)                               # nothing was sent
sdr.tx_channels[0].gain = 7.77                   # CoercionWarning: gain of tx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)

import warnings
warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)   # warnings become exceptions
```
Python's `-W error::ezsdr.EzsdrWarning` does not work: `-W` is read before the package can be imported.

## Running on a USRP X300/X310

- Build `ezsdr-server` with `--features uhd` inside the UHD 4.10 image ([docker/uhd4.10/Dockerfile](docker/uhd4.10/Dockerfile)) and point `EZSDR_SERVER` at it.
- Give `connect` a hardware profile: [MIGRATING_FROM_V3.md](MIGRATING_FROM_V3.md#from-configjson-to-a-profile) shows one and its keys, also for several USRPs. The examples read it from the file `EZSDR_PROFILE` names. Apply the host NIC/sysctl settings (`sudo plan/phase8/tools/bench-host.sh --nic <nic> --apply`).
- **RF safety:** always transmit through >= 30 dB of attenuation in loopback.
- A profile with a transmit channel needs `radio.rf_envelope` in its `environment`, or `connect` and `run` are refused: `"radio.rf_envelope": {"allowed_bands": [{"lo_hz": 2.40e9, "hi_hz": 2.48e9}], "max_gain_db": 0.0}`. Each band holds for what a channel radiates, its centre plus and minus half its sample rate. Receive only needs none.
- Note the wiring in the profile's `environment`, in a section of your own such as `"lab.setup": {"wiring": "cable", "attenuator_db": 30, "external_pa": null, "antennas": null, "distance_m": null}`. The Manifest keeps it and nothing checks it: it is a note, never an authorisation. `radio.rf_envelope`'s `max_gain_db` is the radio's own gain setting and does not count the gain of an external PA.
- Read [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) before relying on hardware timing, throughput, or multi-device behaviour.

## Documentation

- [MIGRATING_FROM_V3.md](MIGRATING_FROM_V3.md) — v3's calls and `config.json`, and what takes their place.
- Project site: <https://k3komatsu.github.io/Ez-SDRv4/>
- [python/examples/README.md](python/examples/README.md) — Easy API examples (Mock and USRP).
- [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) — active limits on MockRadio, simulator, and USRP X300/X310, with workarounds.
- [Ez-SDR_v4_ARCHITECTURE_VISION.md](Ez-SDR_v4_ARCHITECTURE_VISION.md) — architecture design; accepted normative specs live in `design/`.
- [AGENTS.md](AGENTS.md) — repository rules for contributors and agents.
- [handoff.md](handoff.md) — current development state and next steps.
- [k3komatsu/Ez-SDR](https://github.com/k3komatsu/Ez-SDR) — v3 line (behavioural reference only).

## Tests

```sh
cargo test --workspace --no-fail-fast
cargo build -p ezsdr-server -p ezsdr-acceptance --bin ezsdr-server --bin ezsdr-example-server
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python \
    EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" \
    EZSDR_EXAMPLE_SERVER="$TARGET_DIR/debug/ezsdr-example-server" \
    python3 -m unittest discover -s python/tests
```

## Versions

From the v4.0 release:

- **4.0.0 to 4.0.1** repairs faults. Programs, saved files and Rust components keep working. (A profile's `sim.radios` is provisional: KL-68.) A result that was wrong without a warning is repaired here too, and the change log says so.
- **4.0 to 4.1** may change the Python calls and what a Rust component is written against, and may refuse a file that 4.0 saved. The change log gives the old form and the new one. A saved file is refused by its version number; it is never read with another meaning.
- **5.0** is a redesign.

A program that must keep running stays on one line of releases: `ezsdr~=4.0.0` takes 4.0.x only.

## License

[MIT](LICENSE). UHD's host library is under GPLv3: a binary or container image that links it (the `uhd` feature) is distributed under GPLv3's terms as a whole.
